//! Calls to the `podman` program. Arguments are passed one by one, never
//! through a shell, and Podman gets only the environment it needs.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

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

/// Podman's error when a container it killed hasn't exited after a few
/// seconds. The container is still going away: on a busy disk, the kernel
/// can take longer to finish its last writes.
const SLOW_TO_DIE: &str = "did not die within timeout";
/// How long a killed container gets to exit, over all tries.
const STOP_TIME: Duration = Duration::from_secs(60);
const STOP_PAUSE: Duration = Duration::from_millis(500);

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
        let program = crate::find_program("podman", std::env::var_os("PATH").as_deref())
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

    /// Stops a container at once, and returns only when Podman says it has
    /// stopped. One that has stopped already is fine.
    ///
    /// # Errors
    ///
    /// Returns Podman's message if it fails, or if the container is still
    /// there after a minute.
    pub fn stop_now(&self, name: &str) -> Result<(), String> {
        self.call_until_dead(&["stop", "--time=0", name], STOP_TIME)
    }

    /// Stops and removes containers, waiting for them as [`Self::stop_now`]
    /// does.
    ///
    /// # Errors
    ///
    /// As for [`Self::stop_now`].
    pub fn remove_now(&self, containers: &[&str]) -> Result<(), String> {
        let mut args = vec!["rm", "--force", "--time=0", "--"];
        args.extend(containers);
        self.call_until_dead(&args, STOP_TIME)
    }

    /// Repeats a call that kills a container while the only problem is that
    /// the container hasn't exited yet. Any other error is final.
    fn call_until_dead(&self, args: &[&str], limit: Duration) -> Result<(), String> {
        let started = Instant::now();
        loop {
            match self.call(args) {
                Ok(_) => return Ok(()),
                Err(e) if !e.contains(SLOW_TO_DIE) => return Err(e),
                Err(e) if started.elapsed() >= limit => {
                    return Err(format!("{e} (tried for {}s)", started.elapsed().as_secs()));
                }
                Err(_) => std::thread::sleep(STOP_PAUSE),
            }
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

    /// A stand-in for Podman: a shell script that notes each call's
    /// arguments in `calls`, then runs `body`.
    fn stand_in(scratch: &testkit::Scratch, body: &str) -> Podman {
        let script = scratch.path().join("script");
        std::fs::write(&script, format!("echo \"$*\" >>calls\n{body}\n")).unwrap();
        Podman {
            program: PathBuf::from("/bin/sh"),
            env: vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))],
            dir: Some(scratch.path().to_owned()),
        }
    }

    fn until_dead(podman: &Podman, limit: Duration) -> Result<(), String> {
        podman.call_until_dead(&["script", "stop", "name"], limit)
    }

    fn calls(scratch: &testkit::Scratch) -> usize {
        std::fs::read_to_string(scratch.path().join("calls"))
            .unwrap()
            .lines()
            .count()
    }

    const DYING: &str = "echo 'Error: given PID did not die within timeout' >&2; exit 125";

    #[test]
    fn waits_for_a_container_that_is_slow_to_die() {
        let scratch = testkit::Scratch::new();
        let podman = stand_in(
            &scratch,
            &format!("[ \"$(wc -l <calls)\" -gt 2 ] || {{ {DYING}; }}"),
        );
        until_dead(&podman, Duration::from_secs(30)).unwrap();
        assert_eq!(calls(&scratch), 3);
    }

    #[test]
    fn gives_up_on_a_container_that_never_dies() {
        let scratch = testkit::Scratch::new();
        let podman = stand_in(&scratch, DYING);
        let e = until_dead(&podman, Duration::from_millis(700)).unwrap_err();
        assert!(e.contains("did not die") && e.contains("tried for"), "{e}");
        assert!(calls(&scratch) >= 2);
    }

    #[test]
    fn any_other_error_stops_the_tries_at_once() {
        let scratch = testkit::Scratch::new();
        let podman = stand_in(&scratch, "echo 'Error: no such container' >&2; exit 1");
        let e = until_dead(&podman, Duration::from_secs(30)).unwrap_err();
        assert!(e.contains("no such container"), "{e}");
        assert_eq!(calls(&scratch), 1);
    }
}
