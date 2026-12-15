//! Reading a past fix from its project's Git repository, and separating the
//! fix from its tests. It only reads the repository: nothing is checked out.

use std::path::Path;
use std::process::{Command, Stdio};

use assay::gaming::is_test_path;

/// Why there is no task: the fix doesn't make a fair one, or the check
/// itself went wrong.
#[derive(Debug)]
pub enum Stop {
    Rejected(Vec<String>),
    Error(String),
}

impl From<String> for Stop {
    fn from(e: String) -> Self {
        Self::Error(e)
    }
}

/// A past fix, in two parts. A file under one of the task's protected paths
/// is a test; any other is the fix.
#[derive(Debug)]
pub struct Fix {
    pub commit: String,
    pub parent: String,
    pub files: Vec<String>,
    pub patch: Vec<u8>,
    pub test_files: Vec<String>,
    pub test_patch: Vec<u8>,
    /// The folder every test file is in.
    pub test_dir: String,
}

/// Reads `commit` of the repository `repo`.
///
/// # Errors
///
/// Rejects a commit that can't be split into a fix and its tests, and fails
/// if Git does.
pub fn read(repo: &Path, commit: &str, protected: &[String]) -> Result<Fix, Stop> {
    let name = format!("{commit}^{{commit}}");
    let commit = text(git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &name,
        ],
    ))
    .map_err(|_| format!("{} has no commit {commit:?}", repo.display()))?;
    let line = text(git(
        repo,
        &["rev-list", "--parents", "--max-count=1", &commit],
    ))?;
    let parents: Vec<&str> = line.split_whitespace().skip(1).collect();
    let [parent] = parents[..] else {
        return Err(rejected(format!(
            "{commit} has {} parents; a fix has one",
            parents.len()
        )));
    };

    let listed = text(git(
        repo,
        &[
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-status",
            parent,
            &commit,
        ],
    ))?;
    let mut reasons = Vec::new();
    let mut files = Vec::new();
    let mut test_files = Vec::new();
    let mut words = listed.split_terminator('\0');
    while let (Some(status), Some(path)) = (words.next(), words.next()) {
        let path = path.to_owned();
        if protected
            .iter()
            .any(|p| path == *p || path.starts_with(&format!("{p}/")))
        {
            if !matches!(status, "A" | "M") {
                reasons.push(format!(
                    "it removes or replaces the test file {path}, which the final check can't do"
                ));
            }
            test_files.push(path);
        } else {
            if is_test_path(&path, &[]) {
                reasons.push(format!(
                    "it changes {path}, which looks like a test but isn't under protected"
                ));
            }
            files.push(path);
        }
    }
    if files.is_empty() {
        reasons.push("it changes only tests".to_owned());
    }
    let mut folders: Vec<&str> = test_files
        .iter()
        .map(|f| f.rsplit_once('/').map_or("", |(dir, _)| dir))
        .collect();
    folders.sort_unstable();
    folders.dedup();
    let test_dir = match folders[..] {
        [] => {
            reasons.push("it changes no file under protected, so it has no test".to_owned());
            String::new()
        }
        [""] => {
            reasons.push("its test file isn't in a folder".to_owned());
            String::new()
        }
        [dir] => dir.to_owned(),
        _ => {
            reasons.push(format!(
                "its test files are in more than one folder, which a hidden test can't be: {}",
                folders.join(", ")
            ));
            String::new()
        }
    };
    if !reasons.is_empty() {
        return Err(Stop::Rejected(reasons));
    }
    let patch = |files: &[String]| {
        let mut args = vec![
            "diff-tree",
            "-r",
            "-p",
            "--binary",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            parent,
            &commit,
            "--",
        ];
        args.extend(files.iter().map(String::as_str));
        git(repo, &args)
    };
    Ok(Fix {
        patch: patch(&files)?,
        test_patch: patch(&test_files)?,
        parent: parent.to_owned(),
        commit,
        files,
        test_files,
        test_dir,
    })
}

pub fn rejected(reason: impl Into<String>) -> Stop {
    Stop::Rejected(vec![reason.into()])
}

/// Runs Git without the user's settings. Paths are taken literally, and a
/// clone with parts missing doesn't fetch them.
fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .env_clear()
        .envs(std::env::var_os("PATH").map(|p| ("PATH", p)))
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed in {}: {}",
            args[0],
            repo.display(),
            ledger::screen::one_line(&String::from_utf8_lossy(&output.stderr), 400)
        ));
    }
    Ok(output.stdout)
}

fn text(output: Result<Vec<u8>, String>) -> Result<String, String> {
    let text = String::from_utf8(output?).map_err(|_| "git printed a name that isn't UTF-8")?;
    Ok(text.trim_end_matches('\n').to_owned())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use testkit::Scratch;

    /// Runs Git in a test's own repository, which it makes if needed.
    pub fn commit(scratch: &Scratch, files: &[(&str, Option<&str>)]) -> String {
        let repo = scratch.path().join("repo");
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["-c", "user.name=t", "-c", "user.email=t@invalid", "-C"])
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        if !repo.exists() {
            std::fs::create_dir(&repo).unwrap();
            run(&["init", "-q"]);
        }
        for (name, contents) in files {
            match contents {
                Some(text) => scratch.write(&format!("repo/{name}"), text),
                None => std::fs::remove_file(repo.join(name)).unwrap(),
            }
        }
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "x"]);
        run(&["rev-parse", "HEAD"])
    }

    fn protected() -> Vec<String> {
        vec!["m/qa".to_owned(), "m/Test.mk".to_owned()]
    }

    fn reasons(scratch: &Scratch, commit: &str) -> String {
        match read(&scratch.path().join("repo"), commit, &protected()) {
            Err(Stop::Rejected(why)) => why.join("\n"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn separates_a_fix_from_its_test() {
        let s = Scratch::new();
        let parent = commit(
            &s,
            &[("m/a.cxx", Some("old\n")), ("m/qa/t.cxx", Some("one\n"))],
        );
        let fix = commit(
            &s,
            &[
                ("m/a.cxx", Some("new\n")),
                ("m/qa/t.cxx", Some("one\ntwo\n")),
                ("m/qa/[u].cxx", Some("three\n")),
            ],
        );
        let found = read(&s.path().join("repo"), &fix[..12], &protected()).unwrap();
        assert_eq!(found.commit, fix);
        assert_eq!(found.parent, parent);
        assert_eq!(found.files, ["m/a.cxx"]);
        assert_eq!(found.test_files, ["m/qa/[u].cxx", "m/qa/t.cxx"]);
        assert_eq!(found.test_dir, "m/qa");
        let patch = String::from_utf8(found.patch).unwrap();
        assert!(patch.contains("+new") && !patch.contains("+two"), "{patch}");
        let tests = String::from_utf8(found.test_patch).unwrap();
        assert!(
            tests.contains("+two") && tests.contains("+three") && !tests.contains("+new"),
            "{tests}"
        );
    }

    #[test]
    fn rejects_a_commit_without_both_parts() {
        let s = Scratch::new();
        let root = commit(
            &s,
            &[
                ("m/a.cxx", Some("1\n")),
                ("m/qa/t.cxx", Some("1\n")),
                ("m/qa/old.cxx", Some("1\n")),
                ("m/Test.mk", Some("1\n")),
            ],
        );
        assert!(reasons(&s, &root).contains("0 parents"));
        let only_fix = commit(&s, &[("m/a.cxx", Some("2\n"))]);
        assert!(reasons(&s, &only_fix).contains("has no test"));
        let only_test = commit(&s, &[("m/qa/t.cxx", Some("2\n"))]);
        assert!(reasons(&s, &only_test).contains("only tests"));
        let stray = commit(
            &s,
            &[
                ("m/a.cxx", Some("3\n")),
                ("m/qa/t.cxx", Some("3\n")),
                ("n/qa/u.cxx", Some("3\n")),
            ],
        );
        assert!(reasons(&s, &stray).contains("n/qa/u.cxx, which looks like a test"));
        let spread = commit(
            &s,
            &[
                ("m/a.cxx", Some("4\n")),
                ("m/qa/t.cxx", Some("4\n")),
                ("m/Test.mk", Some("4\n")),
            ],
        );
        assert!(reasons(&s, &spread).contains("more than one folder"));
        let removes = commit(&s, &[("m/a.cxx", Some("5\n")), ("m/qa/old.cxx", None)]);
        assert!(reasons(&s, &removes).contains("removes or replaces"));
    }

    #[test]
    fn an_unknown_commit_is_an_error_not_a_rejection() {
        let s = Scratch::new();
        commit(&s, &[("a", Some("1\n"))]);
        for bad in ["0123456789ab", "--all", ""] {
            let found = read(&s.path().join("repo"), bad, &protected());
            assert!(matches!(found, Err(Stop::Error(_))), "{bad}: {found:?}");
        }
    }
}
