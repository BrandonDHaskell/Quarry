//! Calls to the `podman` program. Arguments are passed one by one, never
//! through a shell, and Podman gets only the environment it needs.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::capture;

/// Variables Podman itself needs to find its storage and user session.
/// None of them reach a container: containers get only what `run_args` sets.
const PODMAN_ENV: &[&str] = &[
    "HOME",
    "PATH",
    "USER",
    "LOGNAME",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "DBUS_SESSION_BUS_ADDRESS",
    "TMPDIR",
];

/// Time limit for a Podman management call (not a command in a container).
const CALL_TIME: Duration = Duration::from_secs(120);
const CALL_OUTPUT: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Podman {
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
    dir: Option<PathBuf>,
}

impl Podman {
    /// Finds `podman` on `PATH`.
    ///
    /// # Errors
    ///
    /// Fails if Podman isn't installed.
    pub fn find() -> Result<Self, String> {
        let program = crate::tools::find_program("podman", std::env::var_os("PATH").as_deref())
            .ok_or("podman is not installed or not on PATH")?;
        let env = PODMAN_ENV
            .iter()
            .filter_map(|name| std::env::var_os(name).map(|v| (OsString::from(name), v)))
            .collect();
        Ok(Self {
            program,
            env,
            dir: None,
        })
    }

    /// The same, run from `dir`. Podman's monitor (conmon 2.1) writes an
    /// `oom` file into its working folder after a memory kill.
    pub fn in_dir(&self, dir: &Path) -> Self {
        Self {
            dir: Some(dir.to_owned()),
            ..self.clone()
        }
    }

    /// A `podman` command with its trimmed environment.
    pub fn command<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .args(args);
        if let Some(dir) = &self.dir {
            command.current_dir(dir);
        }
        command
    }

    /// Runs a management call and returns its output.
    ///
    /// # Errors
    ///
    /// Returns Podman's message if it fails or takes too long.
    pub fn call<I, S>(&self, args: I) -> Result<String, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
        let what = describe(&args);
        let done = capture::run(self.command(&args), CALL_TIME, CALL_OUTPUT, 0, || {})
            .map_err(|e| format!("cannot run podman {what}: {e}"))?;
        let text = done.output.text();
        if done.timed_out {
            return Err(format!("podman {what} took over {}s", CALL_TIME.as_secs()));
        }
        match done.status {
            Some(status) if status.success() => Ok(text),
            _ => Err(format!("podman {what} failed: {}", text.trim())),
        }
    }
}

/// The first few words of a call, for error messages.
fn describe(args: &[OsString]) -> String {
    args.iter()
        .take(3)
        .map(|a| a.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A path that is safe to put in a `-v` mount option: absolute, UTF-8, and
/// free of the `:` and `,` that separate Podman's mount fields.
///
/// # Errors
///
/// Returns a message naming the path.
pub fn mount_path(path: &Path) -> Result<&str, String> {
    let text = path
        .to_str()
        .ok_or_else(|| format!("{} is not valid UTF-8", path.display()))?;
    if !path.is_absolute() {
        return Err(format!("{text} is not an absolute path"));
    }
    if text.contains([':', ',']) || text.chars().any(char::is_control) {
        return Err(format!("{text} contains ':', ',' or a control character"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_paths_cannot_add_options() {
        assert!(mount_path(Path::new("/srv/src")).is_ok());
        assert!(mount_path(Path::new("/srv/a,upperdir=/home")).is_err());
        assert!(mount_path(Path::new("/srv/a:/etc")).is_err());
        assert!(mount_path(Path::new("relative")).is_err());
        assert!(mount_path(Path::new("/srv/new\nline")).is_err());
    }

    #[test]
    fn podman_gets_only_the_variables_it_needs() {
        let podman = Podman {
            program: PathBuf::from("/usr/bin/podman"),
            env: vec![(OsString::from("HOME"), OsString::from("/home/x"))],
            dir: None,
        };
        let command = podman.command(["ps"]);
        let envs: Vec<_> = command.get_envs().collect();
        assert_eq!(envs, [(OsStr::new("HOME"), Some(OsStr::new("/home/x")))]);
    }
}
