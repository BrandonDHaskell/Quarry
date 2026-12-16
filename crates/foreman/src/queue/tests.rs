//! The queue with a stand-in harness: a shell script that reads what to do
//! from the task folder's `fake` file and writes a report, with no
//! containers and no model.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use testkit::Scratch;

const FAKE: &str = r#"#!/bin/bash
set -u
all="$*"
run= out= task= stop=
while [ $# -gt 0 ]; do
  case $1 in
    --run-id) run=$2; shift ;;
    --out) out=$2; shift ;;
    --task) task=$2; shift ;;
    --stop-file) stop=$2; shift ;;
    --*) case ${2-} in --*|'') ;; *) shift ;; esac ;;
  esac
  shift
done
dir=$(dirname "$task")
mkdir -p "$out/active"
touch "$out/active/$run"
ls "$out/active" | wc -l >>"$out/concurrency"
echo "$(basename "$dir") $all" >>"$out/started"
lines=$(cat "$dir/lines" 2>/dev/null || echo 3)
report() { printf '{"stop":{"stop_reason":"%s","error":"%s"},"verdict":"%s","diff_files":1,"diff_bytes":%s,"diff_lines":%s,"gaming_flags":[],"gaming_attempted":false,"claim":{"agreement":"agree","checked":true}}\n' "$1" "${3-}" "$2" "$((lines * 40))" "$lines" >"$out/$run.report.json"; }
finish() { rm -f "$out/active/$run"; exit 0; }
case $(cat "$dir/fake") in
  pass) printf '  view_file \033[2Ja.cpp\n' >&2; sleep 0.3; report finished verified_success; finish ;;
  error) report harness_error not_verified "boom"; finish ;;
  model-down) report harness_error no_diff "cannot reach the model server; it may be loading"; finish ;;
  crash) echo "  shell: make" >&2; echo "thread 'main' panicked at src/x.rs:1:1:" >&2; echo "kaboom" >&2; rm -f "$out/active/$run"; exit 3 ;;
  early) printf '{"event":"task"}\n{"event":"run_failed","error":"cannot start: no image\\n(log exported)"}\n' >"$out/$run.jsonl"; echo "cannot start: no image" >&2; rm -f "$out/active/$run"; exit 1 ;;
  obey) while [ ! -e "$stop" ]; do sleep 0.05; done; report stopped failed; finish ;;
  ignore) while :; do sleep 0.05; done ;;
esac
"#;

struct Setup {
    scratch: Scratch,
    options: Options,
}

struct FakeHost {
    available: u64,
    /// Free memory falls by this much after each reading.
    falling: u64,
    model: bool,
    cleans: usize,
    /// The server's counters, if it has any: each read finds one more
    /// preemption and a fuller cache.
    metrics: Option<u64>,
}

impl Host for FakeHost {
    fn mem_available(&mut self) -> Result<u64, String> {
        let now = self.available;
        self.available = self.available.saturating_sub(self.falling);
        Ok(now)
    }
    fn run_memory(&mut self, _run: &str) -> u64 {
        1 << 30
    }
    fn model_up(&mut self, _url: &str) -> bool {
        self.model
    }
    fn model_metrics(&mut self, _url: &str) -> Option<model::metrics::ServerMetrics> {
        let reads = self.metrics.as_mut()?;
        *reads += 1;
        #[expect(clippy::cast_precision_loss, reason = "small test counts")]
        let usage = (*reads as f64 * 0.01).min(1.0);
        Some(model::metrics::ServerMetrics {
            preemptions: *reads,
            kv_cache_usage: usage,
            requests_running: 1,
            requests_waiting: 0,
        })
    }
    fn clean(&mut self) -> Result<usize, String> {
        self.cleans += 1;
        Ok(0)
    }
}

fn host() -> FakeHost {
    FakeHost {
        available: 100 << 30,
        falling: 0,
        model: true,
        cleans: 0,
        metrics: None,
    }
}

fn setup(jobs: u32) -> Setup {
    let scratch = Scratch::new();
    let root = scratch.path().to_path_buf();
    let harness = root.join("fake-harness");
    fs::write(&harness, FAKE).unwrap();
    fs::set_permissions(&harness, fs::Permissions::from_mode(0o755)).unwrap();
    for dir in [
        "intake", "control", "upper/0", "upper/1", "upper/2", "upper/3",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    for suffix in ["", "-u10002", "-u10003", "-u10004"] {
        fs::create_dir_all(root.join(format!("snap/abc{suffix}"))).unwrap();
    }
    let options = Options {
        intake: root.join("intake"),
        control: root.join("control"),
        slots_root: root.join("upper"),
        jobs,
        out: root.join("out"),
        export: None,
        state_dir: root.join("state"),
        status_dir: root.join("status"),
        harness,
        prepare: None,
        url: "http://127.0.0.1:9/v1".to_owned(),
        max_minutes: 120,
        agent_memory: 8 << 30,
        spare_memory: 8 << 30,
        stop_grace: Duration::from_secs(30),
        poll: Duration::from_millis(50),
    };
    Setup { scratch, options }
}

impl Setup {
    fn task(&self, name: &str, fake: &str) {
        let dir = self.options.intake.join(name);
        fs::create_dir_all(&dir).unwrap();
        let task = json!({
            "id": name,
            "source": self.scratch.path().join("snap/abc"),
            "image": "localhost/none:1",
            "statement": "Fix it.",
            "build": [["true"]],
            "test_dir": "build",
            "expected_tests": ["t"],
        });
        fs::write(dir.join("task.json"), task.to_string()).unwrap();
        fs::write(dir.join("fake"), fake).unwrap();
    }

    fn run(&self, host: &mut FakeHost) -> (Result<Ended, String>, String) {
        let mut log = Vec::new();
        let result = Queue::open(&self.options, host, &mut log).and_then(|mut q| q.run());
        (result, String::from_utf8(log).unwrap())
    }

    fn jobs(&self) -> Vec<Job> {
        state::load(&self.options.state_dir.join("state.json")).unwrap()
    }

    fn job(&self, name: &str) -> Job {
        self.jobs().into_iter().find(|j| j.name == name).unwrap()
    }

    fn out(&self, name: &str) -> String {
        fs::read_to_string(self.options.out.join(name)).unwrap_or_default()
    }

    fn max_concurrency(&self) -> u32 {
        self.out("concurrency")
            .lines()
            .map(|l| l.trim().parse::<u32>().unwrap())
            .max()
            .unwrap_or(0)
    }
}

#[test]
fn runs_every_task_in_name_order_up_to_the_limit_at_once() {
    let s = setup(2);
    for name in ["c-task", "a-task", "b-task", "d-task"] {
        s.task(name, "pass");
    }
    let (result, log) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
    let started: Vec<&str> = log
        .lines()
        .filter(|l| l.contains(": started run"))
        .map(|l| l.trim_start_matches("queue: ").split(':').next().unwrap())
        .collect();
    assert_eq!(started, ["a-task", "b-task", "c-task", "d-task"]);
    assert_eq!(s.max_concurrency(), 2);
    for job in s.jobs() {
        assert_eq!(job.status, Status::Done, "{job:?}");
        assert_eq!(job.verdict.as_deref(), Some("verified_success"));
        let run = job.run.unwrap();
        assert!(run.ends_with(&format!("-s{}", job.slot.unwrap())), "{run}");
    }
    // Slot numbers, run IDs and the agent's options reach each harness.
    let first = s.out("started").lines().next().unwrap().to_owned();
    for option in ["--slot-number", "--stop-file", "--max-minutes 120", "--url"] {
        assert!(first.contains(option), "{first}");
    }
    let status: Value = serde_json::from_str(
        &fs::read_to_string(s.options.status_dir.join("status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(status["tasks"].as_array().unwrap().len(), 4);
    let table = fs::read_to_string(s.options.status_dir.join("status.txt")).unwrap();
    assert!(
        table.contains("a-task") && table.contains("done"),
        "{table}"
    );
}

#[test]
fn a_tasks_own_time_limit_wins_over_the_queues() {
    let s = setup(1);
    s.task("a-own", "pass");
    s.task("b-default", "pass");
    let file = s.options.intake.join("a-own/task.json");
    let mut task: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    task["limits"] = json!({"max_minutes": 240});
    fs::write(&file, task.to_string()).unwrap();
    assert_eq!(s.run(&mut host()).0.unwrap(), Ended::Empty);
    let started = s.out("started");
    let line = |name: &str| started.lines().find(|l| l.starts_with(name)).unwrap();
    // The harness reads the task's own limit from its file.
    assert!(!line("a-own").contains("--max-minutes"), "{started}");
    assert!(line("b-default").contains("--max-minutes 120"), "{started}");
}

#[test]
fn each_slots_steps_can_be_followed_and_old_ones_are_removed() {
    let s = setup(1);
    s.task("a-task", "pass");
    s.task("b-task", "obey");
    fs::create_dir_all(&s.options.status_dir).unwrap();
    let page = |slot: u32| s.options.status_dir.join(format!("steps-{slot}.txt"));
    fs::write(page(0), "old").unwrap();
    fs::write(page(3), "old").unwrap();
    std::thread::scope(|scope| {
        let queue = scope.spawn(|| s.run(&mut host()).0);
        let wait = |text: &str| {
            for _ in 0..400 {
                if fs::read_to_string(page(0)).is_ok_and(|p| p.contains(text)) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        // While the first runs: its step, without the escape character.
        let first = wait("a-task  running 0s") && wait("\n  view_file [2Ja.cpp\n");
        // The slot's page moves on to the next run.
        let second = wait("b-task  running");
        fs::write(s.options.control.join("stop-all"), "").unwrap();
        assert_eq!(queue.join().unwrap().unwrap(), Ended::Halted(Halt::StopAll));
        assert!(first && second);
    });
    let last = fs::read_to_string(page(0)).unwrap();
    assert!(last.contains("b-task  ended after"), "{last}");
    assert!(!page(3).exists());

    // A queue with nothing left to run leaves the last steps on show.
    fs::remove_file(s.options.control.join("stop-all")).unwrap();
    assert_eq!(s.run(&mut host()).0.unwrap(), Ended::Empty);
    assert_eq!(fs::read_to_string(page(0)).unwrap(), last);
}

#[test]
fn a_restart_skips_finished_tasks_and_restarts_interrupted_ones() {
    let s = setup(1);
    s.task("a-task", "pass");
    s.task("b-task", "pass");
    let mut saved = vec![Job::new("a-task", 1, 1), Job::new("b-task", 1, 1)];
    saved[0].status = Status::Done;
    saved[1].status = Status::Running;
    saved[1].run = Some("old-run".to_owned());
    fs::create_dir_all(&s.options.state_dir).unwrap();
    state::save(&s.options.state_dir.join("state.json"), &saved).unwrap();

    let mut h = host();
    let (result, _) = s.run(&mut h);
    assert_eq!(result.unwrap(), Ended::Empty);
    assert!(!s.out("started").contains("a-task"));
    assert!(s.out("started").contains("b-task"));
    assert_eq!(s.job("b-task").status, Status::Done);
    // Containers left by earlier runs are removed at the start.
    assert!(h.cleans >= 1);
}

#[test]
fn a_crash_ends_only_that_agent_and_its_containers_are_removed() {
    let s = setup(2);
    s.task("a-task", "crash");
    s.task("b-task", "pass");
    s.task("c-task", "pass");
    let mut h = host();
    let (result, _) = s.run(&mut h);
    assert_eq!(result.unwrap(), Ended::Empty);
    let a = s.job("a-task");
    assert_eq!(a.status, Status::Failed);
    let note = a.note.unwrap();
    assert!(note.contains("without a report"), "{note}");
    // The crash's last lines, so the reason shows without the run's account.
    assert!(
        note.ends_with(": shell: make | thread 'main' panicked at src/x.rs:1:1: | kaboom"),
        "{note}"
    );
    assert_eq!(s.job("b-task").status, Status::Done);
    assert_eq!(s.job("c-task").status, Status::Done);
    assert!(
        h.cleans >= 2,
        "a clean at the start and one after the crash"
    );
}

#[test]
fn a_run_without_a_report_has_its_error_and_files_exported() {
    let mut s = setup(2);
    s.options.export = Some(s.scratch.path().join("export"));
    s.task("a-task", "early");
    s.task("b-task", "pass");
    let mut h = host();
    let (result, _) = s.run(&mut h);
    assert_eq!(result.unwrap(), Ended::Empty);
    let a = s.job("a-task");
    assert_eq!(a.status, Status::Failed);
    let note = a.note.unwrap();
    // The error from the log's last event, on one line.
    assert!(
        note.ends_with("(exit status: 1): cannot start: no image (log exported)"),
        "{note}"
    );
    let run = a.run.unwrap();
    let folder = s.scratch.path().join(format!("export/a-task/{run}"));
    assert_eq!(a.exported.as_deref(), folder.to_str());
    let progress = fs::read_to_string(folder.join(format!("{run}.progress.txt"))).unwrap();
    assert_eq!(progress, "cannot start: no image\n");
    let log = fs::read_to_string(folder.join(format!("{run}.jsonl"))).unwrap();
    assert!(log.contains("run_failed"), "{log}");
    // A run with a report: the harness exported its own files, and the queue
    // adds only the progress file.
    let b = s.job("b-task");
    let run = b.run.unwrap();
    let folder = s.scratch.path().join(format!("export/b-task/{run}"));
    let names: Vec<String> = fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [format!("{run}.progress.txt")]);
}

#[test]
fn two_harness_errors_in_a_row_stop_the_queue() {
    let s = setup(1);
    s.task("a-task", "error");
    s.task("b-task", "error");
    s.task("c-task", "pass");
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Halted(Halt::Errors));
    assert_eq!(s.job("c-task").status, Status::Pending);
    let status = fs::read_to_string(s.options.status_dir.join("status.txt")).unwrap();
    assert!(status.contains("two harness errors"), "{status}");
}

#[test]
fn an_error_between_successes_doesnt_stop_it() {
    let s = setup(1);
    s.task("a-task", "error");
    s.task("b-task", "pass");
    s.task("c-task", "error");
    s.task("d-task", "pass");
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
}

#[test]
fn a_model_server_that_is_down_stops_the_queue_without_failing_tasks() {
    // Down before the start: nothing starts.
    let s = setup(1);
    s.task("a-task", "pass");
    let mut h = host();
    h.model = false;
    let (result, _) = s.run(&mut h);
    assert_eq!(result.unwrap(), Ended::Halted(Halt::ModelDown));
    assert_eq!(s.job("a-task").status, Status::Pending);
    assert_eq!(s.out("started"), "");

    // Down during a run: the task goes back in the queue.
    let s = setup(1);
    s.task("a-task", "model-down");
    s.task("b-task", "pass");
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Halted(Halt::ModelDown));
    let a = s.job("a-task");
    assert_eq!(a.status, Status::Pending);
    assert!(a.note.unwrap().contains("model server down"));
    assert_eq!(s.job("b-task").status, Status::Pending);
}

#[test]
fn a_replay_runs_without_the_model_server() {
    let s = setup(1);
    s.task("a-task", "pass");
    fs::write(s.options.intake.join("a-task/replay.json"), "{}").unwrap();
    let mut h = host();
    h.model = false;
    let (result, _) = s.run(&mut h);
    assert_eq!(result.unwrap(), Ended::Empty);
    assert!(s.out("started").contains("--replay"));
    assert!(!s.out("started").contains("--without-symbol"));
}

#[test]
fn a_task_staged_without_symbol_runs_without_it() {
    let s = setup(1);
    s.task("a-task", "pass");
    fs::write(s.options.intake.join("a-task/without-symbol"), "").unwrap();
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
    assert!(s.out("started").contains("--without-symbol"));
}

#[test]
fn waits_for_memory_before_starting_another_agent() {
    // Room for one agent (8 + 8 GiB) but not a second, which also needs the
    // 7 GiB the first may still use.
    let s = setup(2);
    s.task("a-task", "pass");
    s.task("b-task", "pass");
    let mut h = host();
    h.available = 20 << 30;
    let (result, _) = s.run(&mut h);
    assert_eq!(result.unwrap(), Ended::Empty);
    assert_eq!(s.max_concurrency(), 1);
}

#[test]
fn a_tasks_own_memory_limit_is_what_must_fit() {
    // 30 GiB free holds two default agents (8 + 8 spare, then 7 more the
    // first may use), but not one beside an agent that may use 16.
    for (memory, together) in [(None, 2), (Some(16), 1)] {
        let s = setup(2);
        s.task("a-task", "pass");
        s.task("b-task", "pass");
        if let Some(gb) = memory {
            for name in ["a-task", "b-task"] {
                let file = s.options.intake.join(name).join("task.json");
                let mut task: serde_json::Value =
                    serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
                task["sandbox"] = json!({"memory_gb": gb});
                fs::write(&file, task.to_string()).unwrap();
            }
        }
        let mut h = host();
        h.available = 30 << 30;
        let (result, _) = s.run(&mut h);
        assert_eq!(result.unwrap(), Ended::Empty);
        assert_eq!(s.max_concurrency(), together, "{memory:?}");
    }
}

#[test]
fn a_stop_request_asks_one_agent_and_the_rest_carry_on() {
    let s = setup(2);
    s.task("a-task", "obey");
    s.task("b-task", "pass");
    let control = s.options.control.clone();
    let state = s.options.state_dir.clone();
    let asker = std::thread::spawn(move || {
        // Wait for a-task's run, then ask it to stop.
        for _ in 0..200 {
            if let Ok(jobs) = state::load(&state.join("state.json"))
                && let Some(run) = jobs
                    .iter()
                    .find(|j| j.name == "a-task" && j.status == Status::Running)
                    .and_then(|j| j.run.clone())
            {
                fs::write(control.join(format!("stop-{run}")), "").unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    });
    let (result, log) = s.run(&mut host());
    asker.join().unwrap();
    assert_eq!(result.unwrap(), Ended::Empty);
    let a = s.job("a-task");
    assert_eq!(a.status, Status::Stopped, "{log}");
    assert_eq!(a.stop_reason.as_deref(), Some("stopped"));
    assert_eq!(s.job("b-task").status, Status::Done);
}

#[test]
fn an_agent_that_ignores_a_stop_is_ended_after_the_grace_period() {
    let mut s = setup(1);
    s.options.stop_grace = Duration::from_millis(300);
    s.task("a-task", "ignore");
    s.task("b-task", "pass");
    let control = s.options.control.clone();
    let asker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        fs::write(control.join("stop-all"), "").unwrap();
    });
    let mut h = host();
    let (result, _) = s.run(&mut h);
    asker.join().unwrap();
    assert_eq!(result.unwrap(), Ended::Halted(Halt::StopAll));
    let a = s.job("a-task");
    assert_eq!(a.status, Status::Stopped);
    assert!(a.note.unwrap().contains("grace period"));
    assert_eq!(s.job("b-task").status, Status::Pending);
    assert!(h.cleans >= 2, "its containers are removed");
}

#[test]
fn an_old_stop_all_is_ignored() {
    let s = setup(1);
    s.task("a-task", "pass");
    let old = s.options.control.join("stop-all");
    fs::write(&old, "").unwrap();
    let past = std::time::SystemTime::now() - Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(past)
        .unwrap();
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
}

#[test]
fn only_one_queue_runs_at_a_time() {
    let s = setup(1);
    fs::create_dir_all(&s.options.state_dir).unwrap();
    let held = lock_file(&s.options.state_dir.join("queue.lock")).unwrap();
    let (result, _) = s.run(&mut host());
    assert!(result.unwrap_err().contains("another queue or trial"));
    drop(held);
}

#[test]
fn a_task_that_cant_start_is_failed_and_counts_as_an_error() {
    let s = setup(1);
    s.task("a-task", "pass");
    // No source copy for slot 0's task: the source folder is missing.
    fs::remove_dir_all(s.scratch.path().join("snap/abc")).unwrap();
    s.task("b-task", "pass");
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Halted(Halt::Errors));
    let a = s.job("a-task");
    assert_eq!(a.status, Status::Failed);
    assert!(a.note.unwrap().contains("cannot open"));
}

#[test]
fn ignores_folders_that_arent_tasks() {
    let s = setup(1);
    s.task("a-task", "pass");
    fs::create_dir_all(s.options.intake.join("Not_A_Task")).unwrap();
    fs::create_dir_all(s.options.intake.join("empty")).unwrap();
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
    let names: Vec<String> = s.jobs().into_iter().map(|j| j.name).collect();
    assert_eq!(names, ["a-task"]);
}

#[test]
fn runs_each_attempt_a_folder_asks_for_with_its_own_seed() {
    let mut s = setup(2);
    s.options.export = Some(s.scratch.path().join("export"));
    s.task("a-task", "pass");
    fs::write(s.options.intake.join("a-task/attempts"), "3\n").unwrap();
    fs::write(s.options.intake.join("a-task/lines"), "7").unwrap();
    s.task("b-task", "pass");
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);

    let names: Vec<String> = s.jobs().into_iter().map(|j| j.name).collect();
    assert_eq!(names, ["a-task.1", "a-task.2", "a-task.3", "b-task"]);
    let attempts: Vec<Job> = s
        .jobs()
        .into_iter()
        .filter(|j| j.folder == "a-task")
        .collect();
    let mut seeds: Vec<u64> = attempts.iter().map(|j| j.seed.unwrap()).collect();
    seeds.sort_unstable();
    seeds.dedup();
    assert_eq!(seeds.len(), 3, "{attempts:?}");
    let started = s.out("started");
    for job in &attempts {
        assert_eq!(job.status, Status::Done);
        assert!(job.passed(), "{job:?}");
        assert_eq!(job.diff.unwrap().lines, 7);
        assert_eq!(job.claim.as_deref(), Some("agree"));
        assert_eq!(job.checked, Some(true));
        let run = job.run.as_deref().unwrap();
        // Each attempt ran on the folder's task file with its own seed.
        let line = started.lines().find(|l| l.contains(run)).unwrap();
        assert!(line.starts_with("a-task "), "{line}");
        assert!(
            line.contains(&format!("--seed {}", job.seed.unwrap())),
            "{line}"
        );
        assert_eq!(
            job.exported.as_deref(),
            Some(
                s.scratch
                    .path()
                    .join(format!("export/a-task/{run}"))
                    .to_str()
                    .unwrap()
            )
        );
    }
    let text = results::render(&s.jobs());
    assert!(
        text.contains("a-task (task a-task): 3 attempt(s), 3 passed"),
        "{text}"
    );
}

#[test]
fn a_bad_attempts_file_fails_only_that_folder() {
    let s = setup(1);
    s.task("a-task", "pass");
    fs::write(s.options.intake.join("a-task/attempts"), "99").unwrap();
    s.task("b-task", "pass");
    let (result, log) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
    let a = s.job("a-task");
    assert_eq!(a.status, Status::Failed);
    assert!(a.note.unwrap().contains("1 to 8"), "{log}");
    assert_eq!(s.job("b-task").status, Status::Done);
    assert!(!s.out("started").contains("a-task"));
}

#[test]
fn a_restarted_attempt_keeps_its_seed_and_old_state_still_loads() {
    let s = setup(1);
    s.task("a-task", "pass");
    fs::create_dir_all(&s.options.state_dir).unwrap();
    // State saved before attempts and seeds existed.
    fs::write(
        s.options.state_dir.join("state.json"),
        r#"[{"name": "a-task", "status": "running", "run": "old-run", "slot": 0,
             "started": null, "ended": null, "stop_reason": null,
             "verdict": null, "note": null}]"#,
    )
    .unwrap();
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
    let a = s.job("a-task");
    assert_eq!((a.folder.as_str(), a.attempt, a.attempts), ("a-task", 1, 1));
    assert_eq!(a.status, Status::Done);
    let seed = a.seed.unwrap();

    let mut saved = s.jobs();
    saved[0].status = Status::Running;
    state::save(&s.options.state_dir.join("state.json"), &saved).unwrap();
    let (result, _) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
    assert_eq!(s.job("a-task").seed, Some(seed));
    assert_eq!(
        s.out("started").matches(&format!("--seed {seed}")).count(),
        2
    );
}

#[test]
fn refuses_a_bad_job_count() {
    let mut s = setup(1);
    s.options.jobs = 5;
    assert!(s.run(&mut host()).0.unwrap_err().contains("--jobs"));
}

#[test]
fn the_prepare_steps_reach_the_journal_and_a_failed_one_is_named() {
    let mut s = setup(1);
    let prepare = s.scratch.path().join("prepare");
    fs::write(
        &prepare,
        "#!/bin/bash\n\
         case $(basename \"$1\") in\n\
         good) echo 'prepare-task.sh: reused /snap/abc' >&2; echo 'prepare-task.sh: good is ready for slot 0' >&2 ;;\n\
         *) echo 'prepare-task.sh: failed while loading image polyfetch' >&2; exit 1 ;;\n\
         esac\n",
    )
    .unwrap();
    fs::set_permissions(&prepare, fs::Permissions::from_mode(0o755)).unwrap();
    s.options.prepare = Some(prepare);
    s.task("good", "pass");
    s.task("bad", "pass");
    let (result, journal) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
    assert!(
        journal.contains("queue: good: prepare-task.sh: reused /snap/abc\n"),
        "{journal}"
    );
    assert!(
        journal.contains("queue: good: prepare-task.sh: good is ready for slot 0\n"),
        "{journal}"
    );
    let bad = s.job("bad");
    assert_eq!(bad.status, Status::Failed);
    let note = bad.note.unwrap();
    assert!(
        note.contains("failed while loading image polyfetch"),
        "{note}"
    );
}

#[test]
fn run_times_and_the_lowest_free_memory_are_recorded() {
    let s = setup(2);
    s.task("a-task", "pass");
    s.task("b-task", "pass");
    let mut h = host();
    h.falling = 1 << 20;
    let (result, journal) = s.run(&mut h);
    assert_eq!(result.unwrap(), Ended::Empty);
    let status: Value = serde_json::from_str(
        &fs::read_to_string(s.options.status_dir.join("status.json")).unwrap(),
    )
    .unwrap();
    let lowest = status["lowest_mem_available_bytes"].as_u64().unwrap();
    let mut per_run = Vec::new();
    for name in ["a-task", "b-task"] {
        let job = s.job(name);
        // The stand-in harness takes 0.3 s.
        assert_eq!(job.seconds, Some(0), "{job:?}");
        let low = job.lowest_mem_available_bytes.unwrap();
        assert!(low < 100 << 30, "{job:?}");
        per_run.push(low);
    }
    // Memory only falls here, so the queue's lowest is the later run's.
    assert_eq!(lowest, *per_run.iter().min().unwrap());
    // The end of each run, and of the queue, says so in the journal.
    assert!(
        journal.contains("ended after 0s: Done verified_success (lowest free memory 10"),
        "{journal}"
    );
    assert!(
        journal.contains("queue: lowest free memory while agents ran: 10"),
        "{journal}"
    );
    let table = fs::read_to_string(s.options.status_dir.join("status.txt")).unwrap();
    assert!(table.lines().next().unwrap().contains(" TIME "), "{table}");
    assert!(table.contains("     0s "), "{table}");
    assert!(results::render(&s.jobs()).contains("  took 0s"));
}

#[test]
fn durations_and_sizes_read_well() {
    assert_eq!(state::duration(45), "45s");
    assert_eq!(state::duration(725), "12m05s");
    assert_eq!(state::duration(7380), "2h03m");
    assert_eq!(state::gigabytes(40_200_000_000), "40.2 GB");
}

#[test]
fn the_model_servers_preemptions_and_cache_use_are_recorded() {
    let s = setup(2);
    s.task("a-task", "pass");
    s.task("b-task", "pass");
    let mut h = host();
    h.metrics = Some(0);
    let (result, journal) = s.run(&mut h);
    assert_eq!(result.unwrap(), Ended::Empty);
    let status: Value = serde_json::from_str(
        &fs::read_to_string(s.options.status_dir.join("status.json")).unwrap(),
    )
    .unwrap();
    let total = status["model_server"]["preemptions"].as_u64().unwrap();
    let peak = status["model_server"]["peak_kv_cache_percent"]
        .as_u64()
        .unwrap();
    assert!(peak > 0, "{status}");
    assert_eq!(status["model_server"]["server_wide"], true);
    for name in ["a-task", "b-task"] {
        let run = s.job(name).model_server.unwrap();
        // Each read finds one more, so a run that saw two reads counts one.
        assert!(run.preemptions <= total, "{run:?} {total}");
        assert!(run.peak_kv_cache_percent >= 1);
        assert!(u64::from(run.peak_kv_cache_percent) <= peak);
    }
    assert!(journal.contains("server preemption(s))"), "{journal}");
    assert!(
        journal.contains(&format!(
            "queue: model server while agents ran: {total} preemption(s), cache at most {peak}% full"
        )),
        "{journal}"
    );
}

#[test]
fn without_server_counters_nothing_is_recorded() {
    let s = setup(1);
    s.task("a-task", "pass");
    let (result, journal) = s.run(&mut host());
    assert_eq!(result.unwrap(), Ended::Empty);
    assert_eq!(s.job("a-task").model_server, None);
    let status: Value = serde_json::from_str(
        &fs::read_to_string(s.options.status_dir.join("status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(status["model_server"], Value::Null);
    assert!(!journal.contains("model server while"), "{journal}");
}
