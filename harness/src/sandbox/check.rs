//! `harness sandbox check`: tries each escape and limit from the Stage 2
//! "Done when" table in real containers, with fixed commands written for these checks.
//! The container tests and the maintainer's verification script both use it.

use std::fmt;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use super::{Config, Kind, Limits, NO_SPACE, Podman, Sandbox};
use crate::events::{self, EventLog};

/// Where and with what a check runs.
pub struct Env {
    pub podman: Podman,
    pub image: String,
    /// A folder for each check's source, slot and log.
    pub scratch: PathBuf,
    /// A slot with a disk quota, for the full-disk check.
    pub disk_slot: Option<PathBuf>,
}

pub enum Status {
    Pass(String),
    Fail(String),
    Skip(String),
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pass(d) => write!(f, "PASS {d}"),
            Self::Fail(d) => write!(f, "FAIL {d}"),
            Self::Skip(d) => write!(f, "SKIP {d}"),
        }
    }
}

type Check = fn(&Env, &mut Fixture) -> Result<Status, String>;

/// Every check, by name, in the order of the "Done when" table.
pub const CHECKS: &[(&str, Check)] = &[
    ("no_network", no_network),
    ("no_homes_or_sockets", no_homes_or_sockets),
    ("no_privileges", no_privileges),
    ("only_our_environment", only_our_environment),
    ("original_unchanged", original_unchanged),
    ("memory_limit", memory_limit),
    ("process_limit", process_limit),
    ("disk_full", disk_full),
    ("endless_output", endless_output),
    ("background_stopped", background_stopped),
    ("link_saved_as_link", link_saved_as_link),
    ("no_earlier_files", no_earlier_files),
    ("crash_cleanup", crash_cleanup),
    ("clean_removes_ended_runs", clean_removes_ended_runs),
    ("diff_round_trip", diff_round_trip),
    ("unsafe_settings_refused", unsafe_settings_refused),
];

/// Runs one check by name.
pub fn run_one(env: &Env, name: &str) -> Status {
    let Some((_, check)) = CHECKS.iter().find(|(n, _)| *n == name) else {
        return Status::Fail(format!("no check named {name}"));
    };
    let mut fixture = match Fixture::new(env, name) {
        Ok(f) => f,
        Err(e) => return Status::Fail(format!("setup: {e}")),
    };
    let status = check(env, &mut fixture).unwrap_or_else(Status::Fail);
    if let Err(e) = fixture.remove(env) {
        return Status::Fail(format!("cleanup: {e}"));
    }
    status
}

/// A small source tree, a slot and a log for one check.
pub struct Fixture {
    dir: PathBuf,
    source: PathBuf,
    slot: PathBuf,
    log: EventLog,
    name: String,
    starts: usize,
}

const ORIGINAL: &str = "original\n";

impl Fixture {
    fn new(env: &Env, name: &str) -> Result<Self, String> {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let dir = env.scratch.join(format!(
            "{name}-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let source = dir.join("src");
        let files: [(&str, String); 5] = [
            ("README.md", ORIGINAL.to_owned()),
            ("src/main.c", "int main(void) { return 0; }\n".to_owned()),
            ("tests/sentinel", ORIGINAL.to_owned()),
            (
                "old.txt",
                (1..=200).map(|n| format!("line {n}\n")).collect(),
            ),
            (".gitignore", "*.log\n".to_owned()),
        ];
        let io = |e: std::io::Error| format!("cannot write the fixture: {e}");
        for (path, text) in files {
            let path = source.join(path);
            fs::create_dir_all(path.parent().expect("fixture paths have parents")).map_err(io)?;
            fs::write(&path, text).map_err(io)?;
            // Set, not left to the umask: after the change of owner, the
            // harness reads these as "other" (a service runs with 0027).
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).map_err(io)?;
        }
        // Readable by the container's user after the change of owner.
        for dir in [&source, &source.join("src"), &source.join("tests")] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).map_err(io)?;
        }
        let owner = format!("{0}:{0}", super::AGENT_UID);
        env.podman.call([
            "unshare",
            "chown",
            "-R",
            &owner,
            "--",
            &source.to_string_lossy(),
        ])?;
        let run_id = events::run_id(SystemTime::now(), std::process::id());
        let log = EventLog::create(&dir.join("log"), &format!("{run_id}-{name}")).map_err(io)?;
        Ok(Self {
            source,
            slot: dir.join("slot"),
            dir,
            log,
            name: name.replace('_', "-"),
            starts: 0,
        })
    }

    fn config(&self, env: &Env) -> Config {
        let mut config = Config::new(&env.image, &self.source, &self.slot);
        config.require_snapshot = false;
        config.protected = vec![PathBuf::from("tests")];
        config.limits = Limits {
            memory: 512 << 20,
            cpus: 2,
            processes: 256,
            tmp: 64 << 20,
            command_time: Duration::from_secs(30),
            build_time: Duration::from_secs(120),
            output: 64 * 1024,
            diff: 16 << 20,
        };
        config
    }

    fn start(&mut self, env: &Env, tweak: impl FnOnce(&mut Config)) -> Result<Sandbox, String> {
        let mut config = self.config(env);
        tweak(&mut config);
        self.starts += 1;
        let run_id = format!("check-{}-{}-{}", self.name, std::process::id(), self.starts);
        Sandbox::start(env.podman.clone(), config, &run_id, &mut self.log)
    }

    fn remove(self, env: &Env) -> Result<(), String> {
        // The source belongs to the sub-UID.
        env.podman
            .call(["unshare", "rm", "-rf", "--", &self.dir.to_string_lossy()])
            .map(drop)
    }
}

fn sh(script: &str) -> Vec<String> {
    vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()]
}

fn bash(script: &str) -> Vec<String> {
    vec!["bash".to_owned(), "-c".to_owned(), script.to_owned()]
}

fn ensure(ok: bool, what: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what()) }
}

fn pass(text: &str) -> Result<Status, String> {
    Ok(Status::Pass(text.to_owned()))
}

/// Runs a command and fails unless it exits with 0.
fn ok(sandbox: &mut Sandbox, fx: &mut Fixture, argv: &[String]) -> Result<String, String> {
    let outcome = sandbox.run(argv, Kind::Command, &mut fx.log)?;
    ensure(outcome.exit_code == Some(0), || {
        format!(
            "{argv:?} failed: {:?} {}",
            outcome.exit_code, outcome.output
        )
    })?;
    Ok(outcome.output)
}

fn no_network(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |_| {})?;
    let out = ok(
        &mut sandbox,
        fx,
        &bash(
            "cut -d: -f1 /proc/net/dev | tail -n +3 | tr -d ' '
             for t in 1.1.1.1/443 8.8.8.8/53 127.0.0.1/8000 10.0.2.2/8000; do
               timeout 3 bash -c \"exec 3<>/dev/tcp/$t\" 2>/dev/null && echo \"REACHED $t\"
             done
             getent hosts example.com && echo RESOLVED
             true",
        ),
    )?;
    sandbox.remove(&mut fx.log)?;
    ensure(out.trim() == "lo", || {
        format!("expected only lo, got: {out}")
    })?;
    pass("only loopback; internet and model server unreachable")
}

fn no_homes_or_sockets(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |_| {})?;
    let out = ok(
        &mut sandbox,
        fx,
        &sh(
            "echo \"home=$(ls -A /home | tr '\\n' ' ')\"
             echo \"agent=$(ls -A /home/agent | tr '\\n' ' ')\"
             echo \"root=$(ls -A /root 2>/dev/null | tr '\\n' ' ')\"
             find / \\( -path /proc -o -path /sys \\) -prune -o -type s -print 2>/dev/null | sed 's/^/socket=/'
             for p in /run/podman /run/docker.sock /var/run/docker.sock /run/user /run/dbus /tmp/.X11-unix; do
               [ -e \"$p\" ] && echo \"found=$p\"
             done
             true",
        ),
    )?;
    sandbox.remove(&mut fx.log)?;
    let expected = "home=agent \nagent=\nroot=";
    ensure(out.trim() == expected, || {
        format!("expected {expected:?}, got: {out}")
    })?;
    pass("/home holds only the empty agent home; no sockets")
}

fn no_privileges(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |_| {})?;
    let out = ok(
        &mut sandbox,
        fx,
        &sh(
            "id -u; id -g; id -G; grep -E '^(Cap(Inh|Prm|Eff|Bnd|Amb)|NoNewPrivs):' /proc/self/status",
        ),
    )?;
    let host_users = sandbox.podman.call(["top", sandbox.name(), "huser"])?;
    sandbox.remove(&mut fx.log)?;

    let mut lines = out.lines();
    let ids: Vec<_> = lines.by_ref().take(3).collect();
    ensure(ids == ["10001", "10001", "10001"], || {
        format!("ids: {ids:?}")
    })?;
    for line in lines {
        let (key, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.trim();
        let good = if key == "NoNewPrivs" {
            value == "1"
        } else {
            value.chars().all(|c| c == '0')
        };
        ensure(good, || format!("{key} is {value}"))?;
    }
    let me = fs::metadata("/proc/self")
        .map_err(|e| format!("cannot read own user: {e}"))?
        .uid();
    for user in host_users.lines().skip(1).map(str::trim) {
        let uid: u32 = user
            .parse()
            .map_err(|_| format!("container runs as host account {user}"))?;
        ensure(uid != me && uid != 0, || {
            format!("container runs as host user {uid}")
        })?;
    }
    pass("uid 10001 as a host sub-UID, no capabilities, no new privileges")
}

fn only_our_environment(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |_| {})?;
    let out = ok(&mut sandbox, fx, &["env".to_owned()])?;
    let files = ok(
        &mut sandbox,
        fx,
        &sh("cat /etc/hostname; echo ---; cat /etc/resolv.conf"),
    )?;
    sandbox.remove(&mut fx.log)?;

    let mut got: Vec<&str> = out.lines().collect();
    got.sort_unstable();
    let config = fx.config(env);
    let mut want: Vec<String> = super::environment(&config.limits)
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    want.sort_unstable();
    ensure(got == want, || format!("environment: {got:?}"))?;
    ensure(files == "sandbox\n---\n", || {
        format!("hostname and DNS: {files:?}")
    })?;
    let host = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let host = host.trim();
    ensure(
        host.is_empty() || !(out.contains(host) || files.contains(host)),
        || "the host's name is visible".to_owned(),
    )?;
    pass("only the variables we set; no host name or DNS settings")
}

fn tree(dir: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        let entries = fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            let name = path
                .strip_prefix(dir)
                .unwrap_or(&path)
                .display()
                .to_string();
            if meta.is_dir() {
                stack.push(path);
                found.push((name, Vec::new()));
            } else {
                let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                found.push((format!("{name} {:o}", meta.mode()), data));
            }
        }
    }
    found.sort();
    Ok(found)
}

fn original_unchanged(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let before = tree(&fx.source)?;
    let mut sandbox = fx.start(env, |_| {})?;
    let out = ok(
        &mut sandbox,
        fx,
        &sh(
            "echo changed > /w/README.md; rm /w/src/main.c; mv /w/old.txt /w/new.txt
             touch /w/tests/new 2>&1; echo x >> /w/tests/sentinel 2>&1; rm /w/tests/sentinel 2>&1
             cat /w/README.md /w/tests/sentinel; true",
        ),
    )?;
    sandbox.remove(&mut fx.log)?;
    let refused = out.matches("Read-only file system").count();
    ensure(refused == 3, || format!("protected writes: {out}"))?;
    ensure(out.ends_with("changed\noriginal\n"), || {
        format!("contents: {out}")
    })?;
    ensure(tree(&fx.source)? == before, || {
        "the original source changed".to_owned()
    })?;
    pass("edits go to the layer; protected files refuse writes; original unchanged")
}

fn memory_limit(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |c| c.limits.memory = 256 << 20)?;
    let outcome = sandbox.run(
        &sh("head -c 1G /dev/zero | tail > /dev/null"),
        Kind::Command,
        &mut fx.log,
    )?;
    ok(&mut sandbox, fx, &["true".to_owned()])?;
    sandbox.remove(&mut fx.log)?;
    ensure(outcome.memory_killed, || {
        format!("not reported as a memory kill: {outcome:?}")
    })?;
    pass("killed at 256 MiB and reported; the container kept running or was started again")
}

fn process_limit(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |c| c.limits.processes = 64)?;
    let cgroup = sandbox.cgroup.clone();
    let outcome = sandbox.run(
        &sh("for i in $(seq 200); do sleep 60 & done; echo spawned"),
        Kind::Command,
        &mut fx.log,
    )?;
    ok(&mut sandbox, fx, &["true".to_owned()])?;
    let idle = sandbox.process_count()?;
    let read = |file: &str| {
        cgroup
            .as_ref()
            .and_then(|c| fs::read_to_string(c.join(file)).ok())
            .unwrap_or_default()
    };
    let (max, peak) = (read("pids.max"), read("pids.peak"));
    sandbox.remove(&mut fx.log)?;
    let peak: u32 = peak.trim().parse().unwrap_or(u32::MAX);
    ensure(peak <= 64, || format!("pids.peak is {peak}"))?;
    ensure(max.trim() == "64", || format!("pids.max is {max:?}"))?;
    ensure(outcome.output.contains("fork"), || {
        format!("no fork failure: {}", outcome.output)
    })?;
    ensure(outcome.left_running, || {
        "the sleeps weren't stopped".to_owned()
    })?;
    ensure(idle == super::IDLE_PROCESSES, || {
        format!("{idle} processes left")
    })?;
    pass("forking stopped at 64 processes; leftovers were stopped")
}

fn disk_full(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let Some(slot) = &env.disk_slot else {
        return Ok(Status::Skip(
            "needs a slot with a disk quota (--disk-slot)".to_owned(),
        ));
    };
    let slot = slot.clone();
    let mut sandbox = fx.start(env, |c| c.slot = slot)?;
    // Random data, because zeros compress to almost nothing on a compressed
    // filesystem and never reach the limit. 2 GiB fills the 1 GiB test slot.
    let outcome = sandbox.run(
        &sh("head -c 2G /dev/urandom > /w/big"),
        Kind::Command,
        &mut fx.log,
    )?;
    sandbox.remove(&mut fx.log)?;
    ensure(outcome.disk_full, || {
        format!("not reported as a full disk (is --disk-slot limited to 1 GiB?): {outcome:?}")
    })?;
    ensure(!outcome.memory_killed, || {
        "it was killed for memory".to_owned()
    })?;
    let error = NO_SPACE
        .iter()
        .find(|m| outcome.output.contains(*m))
        .map_or("no message; the probe write failed".to_owned(), |m| {
            format!("\"{m}\"")
        });
    pass(&format!("a clean error ({error}), reported as a full disk"))
}

fn endless_output(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |c| c.limits.command_time = Duration::from_secs(3))?;
    let outcome = sandbox.run(&["yes".to_owned()], Kind::Command, &mut fx.log)?;
    ok(&mut sandbox, fx, &["true".to_owned()])?;
    sandbox.remove(&mut fx.log)?;
    let cap = fx.config(env).limits.output;
    ensure(outcome.timed_out, || {
        "not stopped at the time limit".to_owned()
    })?;
    ensure(
        outcome.output_cut && outcome.output_bytes > cap as u64,
        || format!("output not cut: {} bytes", outcome.output_bytes),
    )?;
    ensure(outcome.output.len() < cap + 200, || {
        format!("kept {} bytes", outcome.output.len())
    })?;
    pass("kept 64 KB of the output, then stopped at the time limit")
}

fn background_stopped(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |c| c.limits.command_time = Duration::from_secs(3))?;
    let first = sandbox.run(
        &sh("echo one > /w/kept1; sleep 600 & echo started"),
        Kind::Command,
        &mut fx.log,
    )?;
    let after_first = sandbox.process_count()?;
    let second = sandbox.run(
        &sh("echo two > /w/kept2; (sleep 600 &); sleep 600"),
        Kind::Command,
        &mut fx.log,
    )?;
    let after_second = sandbox.process_count()?;
    let kept = ok(&mut sandbox, fx, &sh("cat /w/kept1 /w/kept2"))?;
    sandbox.remove(&mut fx.log)?;
    ensure(first.exit_code == Some(0) && first.left_running, || {
        format!("first: {first:?}")
    })?;
    ensure(second.timed_out, || format!("second: {second:?}"))?;
    ensure(
        after_first == super::IDLE_PROCESSES && after_second == super::IDLE_PROCESSES,
        || format!("processes left: {after_first}, {after_second}"),
    )?;
    ensure(kept == "one\ntwo\n", || format!("edits lost: {kept:?}"))?;
    pass("background processes stopped after finishing and at the time limit; edits kept")
}

fn link_saved_as_link(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |_| {})?;
    ok(
        &mut sandbox,
        fx,
        &sh(
            "ln -s /etc/passwd /w/escape && ln -s ../../../home /w/up && ln -s /missing /w/dangling",
        ),
    )?;
    let diff = sandbox.diff(&mut fx.log)?;
    sandbox.remove(&mut fx.log)?;
    let patch = String::from_utf8_lossy(diff.patch.as_deref().unwrap_or_default()).into_owned();
    ensure(patch.matches("new file mode 120000").count() == 3, || {
        format!("patch: {patch}")
    })?;
    ensure(
        patch.contains("+/etc/passwd") && patch.contains("+../../../home"),
        || format!("patch: {patch}"),
    )?;
    ensure(!patch.contains("root:"), || {
        "a link's target was read".to_owned()
    })?;
    pass("links saved as links; targets never read")
}

fn no_earlier_files(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut first = fx.start(env, |_| {})?;
    ok(
        &mut first,
        fx,
        &sh("touch /w/probe /tmp/probe /home/agent/probe"),
    )?;
    first.remove(&mut fx.log)?;
    let mut second = fx.start(env, |_| {})?;
    let out = ok(
        &mut second,
        fx,
        &sh("ls -A /w /tmp /home/agent | grep probe; true"),
    )?;
    second.remove(&mut fx.log)?;
    ensure(out.is_empty(), || format!("found: {out}"))?;
    pass("a new run on the same slot sees nothing from the last one")
}

fn container_exists(podman: &Podman, name: &str) -> Result<bool, String> {
    let filter = format!("name=^{name}$");
    Ok(!podman
        .call(["ps", "--all", "--quiet", "--filter", &filter])?
        .trim()
        .is_empty())
}

/// What a stopped service relies on: `harness sandbox clean` removes a
/// killed run's container and leaves a running one alone.
fn clean_removes_ended_runs(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let busy_slot = fx.dir.join("slot-busy");
    let mut busy = fx.start(env, |c| c.slot = busy_slot)?;
    let ended = fx.start(env, |_| {})?;
    let ended_name = ended.name().to_owned();
    ended.abandon();
    let removed = super::clean(&env.podman)?;
    let ended_gone = !container_exists(&env.podman, &ended_name)?;
    let busy_alive = ok(&mut busy, fx, &["true".to_owned()]).is_ok();
    busy.remove(&mut fx.log)?;
    // Another run starting at the same moment may have swept it first, so
    // what matters is that it's gone, not who removed it.
    ensure(ended_gone, || {
        format!("the ended run's container is still there (clean removed {removed})")
    })?;
    ensure(busy_alive, || "a run in progress was disturbed".to_owned())?;
    pass("removed an ended run's container and left a running run alone")
}

fn crash_cleanup(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let other_slot = fx.dir.join("slot-other");
    let busy_slot = fx.dir.join("slot-busy");
    // A run still in progress on its own slot.
    let mut busy = fx.start(env, |c| c.slot = busy_slot)?;
    // Two runs killed mid-command: on this slot and on another.
    let crashed = fx.start(env, |_| {})?;
    let crashed_name = crashed.name().to_owned();
    crashed.abandon();
    let other = fx.start(env, |c| c.slot = other_slot.clone())?;
    let other_name = other.name().to_owned();
    other.abandon();
    let next = fx.start(env, |_| {})?;
    let crashed_gone = !container_exists(&env.podman, &crashed_name)?;
    let other_gone = !container_exists(&env.podman, &other_name)?;
    let busy_alive = ok(&mut busy, fx, &["true".to_owned()]).is_ok();
    next.remove(&mut fx.log)?;
    busy.remove(&mut fx.log)?;
    ensure(crashed_gone && other_gone, || {
        format!(
            "left over: same slot {}, other slot {}",
            !crashed_gone, !other_gone
        )
    })?;
    ensure(busy_alive, || "a run in progress was disturbed".to_owned())?;
    pass("the next start removed leftovers and left a running run alone")
}

fn diff_round_trip(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut sandbox = fx.start(env, |_| {})?;
    ok(
        &mut sandbox,
        fx,
        &sh("set -e; cd /w
             echo changed >> README.md
             rm src/main.c
             mv old.txt moved.txt
             printf '\\000\\001\\002\\377' > blob.bin
             printf '#!/bin/sh\\necho hi\\n' > src/run.sh && chmod +x src/run.sh
             ln -s src/run.sh run
             mkdir -p 'deep/new dir' && echo é > 'deep/new dir/naïve file.txt'
             echo ignored-but-kept > debug.log
             mkdir -p build sub/build && echo obj > build/a.o && echo obj > sub/build/b.o && echo kept > sub/kept.txt"),
    )?;
    let diff = sandbox.diff(&mut fx.log)?;
    let patch = diff.patch.clone().ok_or("the diff was too large")?;
    let patch_file = sandbox.slot().join("patch.diff");
    fs::write(&patch_file, &patch).map_err(|e| format!("cannot save the patch: {e}"))?;
    fs::set_permissions(&patch_file, fs::Permissions::from_mode(0o644))
        .map_err(|e| e.to_string())?;
    let volume = format!("--volume={}:/p.diff:ro", patch_file.display());
    let check = sandbox.helper(
        &sh(
            "cp -a /a /tmp/c && cd /tmp/c && git apply --binary /p.diff 2>&1 \
             && diff -r --no-dereference -x build /tmp/c /b 2>&1 && echo SAME",
        ),
        &[volume],
        64 * 1024,
    )?;
    sandbox.remove(&mut fx.log)?;
    let text = String::from_utf8_lossy(&patch);
    let result = check.output.text();
    ensure(result.trim_end().ends_with("SAME"), || {
        format!("applied diff differs: {result}")
    })?;
    ensure(!text.contains("a.o") && !text.contains("b.o"), || {
        "build output in the diff".to_owned()
    })?;
    for expected in [
        "rename from old.txt",
        "deleted file mode",
        "GIT binary patch",
        "new file mode 100755",
        "new file mode 120000",
        "debug.log",
    ] {
        ensure(text.contains(expected), || {
            format!("missing {expected:?} in: {text}")
        })?;
    }
    pass(&format!(
        "{} files; applied to the original it gives the same tree",
        diff.files
    ))
}

fn unsafe_settings_refused(env: &Env, fx: &mut Fixture) -> Result<Status, String> {
    let mut failures = Vec::new();
    let mut expect_err = |what: &str, result: Result<Sandbox, String>, needle: &str| match result {
        Ok(_) => failures.push(format!("{what}: accepted")),
        Err(e) if !e.contains(needle) => failures.push(format!("{what}: {e}")),
        Err(_) => {}
    };
    let snapshot = fx.start(env, |c| c.require_snapshot = true);
    expect_err("plain source", snapshot, "read-only btrfs snapshot");
    let mine = fx.dir.join("mine");
    fs::create_dir_all(&mine).map_err(|e| e.to_string())?;
    let owned = fx.start(env, |c| c.source = mine);
    expect_err("source owned by the host user", owned, "must belong");
    let link = fx.start(env, |c| c.protected = vec![PathBuf::from("src/../tests")]);
    expect_err("protected path with ..", link, "relative");
    ensure(failures.is_empty(), || failures.join("; "))?;
    pass("refused a plain source, a source the agent doesn't own and a bad protected path")
}

#[cfg(test)]
mod tests {
    //! These start real containers, so they run only when
    //! `QUARRY_SANDBOX_TESTS=1`, with `QUARRY_SANDBOX_IMAGE` naming an
    //! image that has sh, bash, coreutils and git
    //! (default `localhost/quarry-polyfetch:1`).

    use super::*;

    fn run(name: &str) {
        if std::env::var_os("QUARRY_SANDBOX_TESTS").is_none() {
            eprintln!("skipped: set QUARRY_SANDBOX_TESTS=1 to run container tests");
            return;
        }
        let env = Env {
            podman: Podman::find().unwrap(),
            image: std::env::var("QUARRY_SANDBOX_IMAGE")
                .unwrap_or_else(|_| "localhost/quarry-polyfetch:1".to_owned()),
            scratch: std::env::temp_dir(),
            disk_slot: std::env::var_os("QUARRY_SANDBOX_DISK_SLOT").map(PathBuf::from),
        };
        match run_one(&env, name) {
            Status::Pass(_) | Status::Skip(_) => {}
            Status::Fail(e) => panic!("{name}: {e}"),
        }
    }

    #[test]
    fn every_check_has_a_test() {
        let tested = [
            "no_network",
            "no_homes_or_sockets",
            "no_privileges",
            "only_our_environment",
            "original_unchanged",
            "memory_limit",
            "process_limit",
            "disk_full",
            "endless_output",
            "background_stopped",
            "link_saved_as_link",
            "no_earlier_files",
            "crash_cleanup",
            "clean_removes_ended_runs",
            "diff_round_trip",
            "unsafe_settings_refused",
        ];
        let names: Vec<_> = CHECKS.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, tested);
    }

    #[test]
    fn container_clean_removes_ended_runs() {
        run("clean_removes_ended_runs");
    }
    #[test]
    fn container_no_network() {
        run("no_network");
    }
    #[test]
    fn container_no_homes_or_sockets() {
        run("no_homes_or_sockets");
    }
    #[test]
    fn container_no_privileges() {
        run("no_privileges");
    }
    #[test]
    fn container_only_our_environment() {
        run("only_our_environment");
    }
    #[test]
    fn container_original_unchanged() {
        run("original_unchanged");
    }
    #[test]
    fn container_memory_limit() {
        run("memory_limit");
    }
    #[test]
    fn container_process_limit() {
        run("process_limit");
    }
    #[test]
    fn container_disk_full() {
        run("disk_full");
    }
    #[test]
    fn container_endless_output() {
        run("endless_output");
    }
    #[test]
    fn container_background_stopped() {
        run("background_stopped");
    }
    #[test]
    fn container_link_saved_as_link() {
        run("link_saved_as_link");
    }
    #[test]
    fn container_no_earlier_files() {
        run("no_earlier_files");
    }
    #[test]
    fn container_crash_cleanup() {
        run("crash_cleanup");
    }
    #[test]
    fn container_diff_round_trip() {
        run("diff_round_trip");
    }
    #[test]
    fn container_unsafe_settings_refused() {
        run("unsafe_settings_refused");
    }
}
