//! Files that leave a run: the copies exported for the maintainer, private
//! files in the run's own folder, and which release made them.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The Git commit this build came from, with `-dirty` for uncommitted
/// changes (see `build.rs`).
pub const BUILD_COMMIT: &str = env!("QUARRY_HARNESS_COMMIT");

/// The release this harness came from: the tag and commit in the
/// `release.txt` that `stage-release.sh` puts beside the binary, or `null`
/// for a build that wasn't staged.
pub fn release() -> Value {
    let Some(path) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("release.txt")))
    else {
        return Value::Null;
    };
    read_release(&path)
}

fn read_release(path: &Path) -> Value {
    use std::io::Read;
    let mut text = String::new();
    let read = fs::File::open(path).and_then(|f| f.take(4096).read_to_string(&mut text));
    if read.is_err() {
        return Value::Null;
    }
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(' '))
            .map(|v| crate::screen::one_line(v.trim(), 100))
    };
    json!({"tag": field("tag"), "commit": field("commit")})
}

/// Copies `files` into `dir/TASK/RUN/`, readable by the folder's group.
///
/// The export folder is set-group-ID and belongs to a group `quarry` isn't
/// in, so new folders and files inherit that group. Changing a folder's mode
/// would drop the set-group-ID bit, because `quarry` isn't a member, so
/// folders are left as made and only checked: the process's umask must let
/// the group read (the service sets 0027).
///
/// # Errors
///
/// Fails if a copy fails or the result isn't readable by the group.
pub fn export(dir: &Path, task: &str, run_id: &str, files: &[PathBuf]) -> Result<PathBuf, String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let target = dir.join(task).join(run_id);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o750)
        .create(&target)
        .map_err(|e| format!("cannot create {}: {e}", target.display()))?;
    for folder in [dir.join(task), target.clone()] {
        let meta =
            fs::metadata(&folder).map_err(|e| format!("cannot read {}: {e}", folder.display()))?;
        if meta.mode() & 0o050 != 0o050 {
            return Err(format!(
                "{} isn't readable by its group (mode {:o}); run with umask 0027",
                folder.display(),
                meta.mode() & 0o7777
            ));
        }
    }
    for file in files {
        let name = file
            .file_name()
            .ok_or_else(|| format!("{} has no file name", file.display()))?;
        let to = target.join(name);
        let bytes = fs::read(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o640)
            .open(&to)
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(|e| format!("cannot write {}: {e}", to.display()))?;
        // A file's mode can be set without losing anything: only folders
        // carry the set-group-ID bit here.
        fs::set_permissions(&to, fs::Permissions::from_mode(0o640))
            .map_err(|e| format!("cannot set the mode of {}: {e}", to.display()))?;
    }
    Ok(target)
}

/// Writes a new file that only its owner can read.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use testkit::Scratch;

    #[test]
    fn reads_the_release_beside_the_binary() {
        let scratch = Scratch::new();
        scratch.write(
            "release.txt",
            "tag stage4-qwen-1\ncommit 86ad1ba\nbuilt 2026-12-14T06:00:00Z\n",
        );
        assert_eq!(
            read_release(&scratch.path().join("release.txt")),
            json!({"tag": "stage4-qwen-1", "commit": "86ad1ba"})
        );
        scratch.write("partial.txt", "commit 86ad1ba\n");
        assert_eq!(
            read_release(&scratch.path().join("partial.txt")),
            json!({"tag": null, "commit": "86ad1ba"})
        );
        assert_eq!(
            read_release(&scratch.path().join("absent.txt")),
            Value::Null
        );
    }

    #[test]
    fn exports_copies_the_group_can_read() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let scratch = Scratch::new();
        scratch.write("out/run.jsonl", "log\n");
        scratch.write("out/run.diff", "diff\n");
        let files = [
            scratch.path().join("out/run.jsonl"),
            scratch.path().join("out/run.diff"),
        ];
        let dir = scratch.path().join("export");
        let target = export(&dir, "clamp", "run", &files).unwrap();
        assert_eq!(target, dir.join("clamp/run"));
        for name in ["run.jsonl", "run.diff"] {
            let meta = fs::metadata(target.join(name)).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o640, "{name}");
        }
        assert_eq!(
            fs::read_to_string(target.join("run.diff")).unwrap(),
            "diff\n"
        );
        // A second run of the same task goes in its own folder; the same run
        // twice is refused rather than overwritten.
        assert!(export(&dir, "clamp", "run2", &files).is_ok());
        assert!(export(&dir, "clamp", "run", &files).is_err());

        // A task folder the group can't read is refused, not changed.
        fs::DirBuilder::new()
            .mode(0o700)
            .create(dir.join("closed"))
            .unwrap();
        fs::set_permissions(dir.join("closed"), fs::Permissions::from_mode(0o700)).unwrap();
        let e = export(&dir, "closed", "run", &files).unwrap_err();
        assert!(e.contains("umask 0027"), "{e}");
    }
}
