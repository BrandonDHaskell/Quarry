//! Records the Git commit Quarry was built from, so each run's log says
//! exactly which build produced it.

use std::process::Command;

fn main() {
    // Commits move HEAD or the index; an edit to any crate can make the
    // build dirty. Cargo scans a folder for changes to anything inside it.
    for path in [
        "../../.git/HEAD",
        "../../.git/index",
        "../../crates",
        "../../Cargo.toml",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let commit = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".to_owned());
    // Uncommitted changes to tracked files make the commit alone misleading.
    let dirty =
        git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
    let version = if dirty {
        format!("{commit}-dirty")
    } else {
        commit
    };
    println!("cargo:rustc-env=QUARRY_HARNESS_COMMIT={version}");
}
