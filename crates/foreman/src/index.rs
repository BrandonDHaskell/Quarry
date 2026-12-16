//! `quarry task index`: makes the index the `symbol` tool needs, and adds it
//! to an admitted task's folder.
//!
//! It asks the project's build system how each file of one module is
//! compiled, then has clangd read them, all in the task's container, with the
//! source as the agent first gets it. So the index can't know the fix or the
//! hidden test. The project's own code runs here, never Qwen's.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use ledger::events::EventLog;
use ledger::record::write_private;
use mason::lsp::Client;
use mason::symbol::{INDEX_DIR, clangd};
use pit::{Kind, Podman, Sandbox};
use task::{Task, refuse_quarry};

/// Reading a whole module for the first time.
const INDEX_TIME: Duration = Duration::from_secs(30 * 60);
const READ_TIME: Duration = Duration::from_secs(120);
const MAX_ARCHIVE: usize = 256 << 20;
const MAX_SEED: usize = 16 << 20;
const ARCHIVE: &str = "symbol.tar";

/// Writes `compile_commands.json` for all of LibreOffice. Its script expects
/// settings that `make` would give it.
const GBUILD_COMMANDS: &str = "make gbuildtojson DO_FETCH_TARBALLS= && \
    CC=gcc CXX=g++ GPERF=/usr/bin/gperf SRCDIR=/w BUILDDIR=/w INSTDIR=/w/instdir WORKDIR=/w/workdir \
    python3 bin/gbuild-to-ide --ide vim --make make";

/// Keeps one module's files, and prints how many, then the smallest.
const KEEP_MODULE: &str = r#"
import json, os, sys
folder, module = sys.argv[1:]
with open("/w/compile_commands.json") as f:
    kept = [e for e in json.load(f) if e["file"].startswith("/w/" + module + "/") and os.path.isfile(e["file"])]
os.mkdir(folder)
with open(folder + "/compile_commands.json", "w") as f:
    json.dump(kept, f)
print(len(kept))
if kept:
    print(min((os.path.getsize(e["file"]), e["file"]) for e in kept)[1][len("/w/"):])
"#;

pub struct Settings {
    /// The admitted task's folder.
    pub folder: PathBuf,
    pub module: String,
    /// The prepared source to read, whatever the task's `source` says.
    pub source: PathBuf,
    pub slot: PathBuf,
    pub log_dir: PathBuf,
    pub require_snapshot: bool,
}

#[derive(Debug)]
pub struct Outcome {
    /// Source files indexed.
    pub files: usize,
    pub bytes: usize,
    pub archive: PathBuf,
    pub log: PathBuf,
}

/// Makes the index and adds it to the task.
///
/// # Errors
///
/// Fails if the task, the source or the sandbox can't be used, the build
/// system can't say how the module is compiled, or clangd can't read it. The
/// task's folder is then as it was.
pub fn run(s: &Settings, progress: &mut dyn Write) -> Result<Outcome, String> {
    refuse_quarry(&s.source)?;
    let path = s.folder.join("task.json");
    let text =
        fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut file: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    // The index needs none of the tests, and their paths only exist once the
    // task is staged.
    let mut draft = file.clone();
    if let Some(fields) = draft.as_object_mut() {
        for name in ["expected_tests", "hidden", "assay", "symbol"] {
            fields.remove(name);
        }
    }
    let mut task = Task::draft(draft).map_err(|e| format!("{}: {e}", path.display()))?;
    task.source.clone_from(&s.source);
    if !matches!(task.tests, task::Tests::Gbuild { .. }) {
        return Err("only tasks that build with gbuild can have an index so far".to_owned());
    }

    let run_id = ledger::events::unique_run_id(SystemTime::now(), std::process::id());
    let mut log = EventLog::create(&s.log_dir, &run_id)
        .map_err(|e| format!("cannot create a log in {}: {e}", s.log_dir.display()))?;
    let slot = pit::slots::Slot::new(0, &s.slot, &task.source)?;
    let limits = crate::sandbox_limits(&task.resources);
    let config = crate::container(&task, &slot, s.require_snapshot, &limits);
    let mut sandbox = Sandbox::start(Podman::find()?, config, &run_id, &mut log)?;
    let made = make(&mut sandbox, &s.module, &mut log, progress);
    sandbox.remove(&mut log)?;
    let (files, seed, archive) = made?;

    let to = s.folder.join(ARCHIVE);
    // Written beside the old one and renamed, as the task may already have one.
    let replace = |path: &PathBuf, bytes: &[u8]| {
        let new = path.with_extension("new");
        match fs::remove_file(&new) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("cannot remove {}: {e}", new.display()));
            }
            _ => {}
        }
        write_private(&new, bytes)?;
        fs::rename(&new, path).map_err(|e| format!("cannot write {}: {e}", path.display()))
    };
    replace(&to, &archive)?;
    file["symbol"] = json!({
        "index": format!("{}/{ARCHIVE}", crate::admit::TASK_DIR),
        "module": s.module,
        "seed": seed,
    });
    let mut text = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
    text.push(b'\n');
    replace(&path, &text)?;
    Ok(Outcome {
        files,
        bytes: archive.len(),
        archive: to,
        log: log.path().to_owned(),
    })
}

/// The number of files indexed, the seed and the archive.
fn make(
    sandbox: &mut Sandbox,
    module: &str,
    log: &mut EventLog,
    progress: &mut dyn Write,
) -> Result<(usize, String, Vec<u8>), String> {
    let words = |argv: &[&str]| argv.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
    let mut say = |what: &str| {
        let _ = writeln!(progress, "index: {what}"); // progress only
    };
    say("asking the build system how each file is compiled");
    let asked = sandbox.run(&words(&["sh", "-c", GBUILD_COMMANDS]), Kind::Build, log)?;
    if asked.exit_code != Some(0) || asked.timed_out {
        return Err(format!(
            "the build system couldn't say how files are compiled: {}",
            ledger::screen::one_line(&asked.output, 800)
        ));
    }
    let kept = sandbox.exec(
        &words(&["python3", "-I", "-c", KEEP_MODULE, INDEX_DIR, module]),
        None,
        READ_TIME,
        4096,
    )?;
    if !kept.success() {
        return Err(format!(
            "cannot read the build system's answer: {}",
            kept.stderr.trim()
        ));
    }
    let kept = String::from_utf8_lossy(&kept.stdout).into_owned();
    let mut lines = kept.lines();
    let files: usize = lines.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    let Some(seed) = lines.next().filter(|_| files > 0) else {
        return Err(format!("the build system lists no source in {module}/"));
    };

    say(&format!("reading {files} files of {module}/"));
    let opened = sandbox.exec(&words(&["cat", "--", seed]), None, READ_TIME, MAX_SEED)?;
    let cpus = sandbox.limits().cpus;
    let command = sandbox.command_with_input(&clangd(INDEX_TIME, cpus));
    let mut client = Client::start(command, INDEX_TIME)?;
    client.notify(
        "textDocument/didOpen",
        &json!({"textDocument": {
            "uri": format!("file:///w/{seed}"), "languageId": "cpp", "version": 1,
            "text": String::from_utf8_lossy(&opened.stdout),
        }}),
    );
    let indexed = client.wait_for_index();
    client.stop();
    indexed?;

    // Every file must have its part of the index: a missing one would make
    // `symbol` say "nothing found" with no sign that anything is wrong.
    let count = r#"cd -- "$1" && python3 -I -c '
import json, os
names = [os.path.basename(e["file"]) for e in json.load(open("compile_commands.json"))]
have = {n.rsplit(".", 2)[0] for n in os.listdir(".cache/clangd/index")}
print(" ".join(sorted(n for n in names if n not in have)[:10]))'"#;
    let missing = sandbox.exec(
        &words(&["sh", "-c", count, "sh", INDEX_DIR]),
        None,
        READ_TIME,
        4096,
    )?;
    let names = String::from_utf8_lossy(&missing.stdout).trim().to_owned();
    if !missing.success() || !names.is_empty() {
        return Err(format!(
            "clangd left files out of its index: {names} {}",
            missing.stderr.trim()
        ));
    }
    let packed = sandbox.exec(
        &words(&[
            "tar",
            "-c",
            "--format=posix",
            "-C",
            INDEX_DIR,
            "-f",
            "-",
            ".",
        ]),
        None,
        READ_TIME,
        MAX_ARCHIVE,
    )?;
    if !packed.success() || packed.stdout_cut {
        return Err(format!(
            "cannot pack the index, or it's over {MAX_ARCHIVE} bytes: {}",
            packed.stderr.trim()
        ));
    }
    Ok((files, seed.to_owned(), packed.stdout))
}
