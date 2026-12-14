//! Short helper commands in the container with input and separate output,
//! for the tools that read and write files. Agent commands use `capture`.

use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const MAX_STDERR: u64 = 4096;
/// Extra time for Podman itself, past the limit the container enforces.
const GRACE: Duration = Duration::from_secs(5);
/// `timeout -s KILL` exits with this when it killed the command.
const KILLED: i32 = 137;

#[derive(Debug)]
pub struct Exec {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    /// Standard output went past the cap; `stdout` holds the start.
    pub stdout_cut: bool,
    pub stderr: String,
    pub timed_out: bool,
}

impl Exec {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// Runs `command`, writing `input` to it, keeping `max_stdout` bytes of its
/// output and killing it if it outlives `limit` plus a grace period.
pub(super) fn run(
    mut command: Command,
    input: Option<&[u8]>,
    limit: Duration,
    max_stdout: usize,
) -> Result<Exec, String> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot run podman exec: {e}"))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");

    let input = input.map(<[u8]>::to_vec);
    let writer = thread::spawn(move || -> io::Result<()> {
        if let (Some(mut pipe), Some(bytes)) = (stdin, input) {
            pipe.write_all(&bytes)?;
        }
        Ok(())
    });
    let cap = max_stdout as u64;
    let out_reader = thread::spawn(move || {
        let mut kept = Vec::new();
        let mut stdout = stdout;
        let result = (&mut stdout).take(cap + 1).read_to_end(&mut kept);
        // Drain the rest so the command isn't blocked writing it.
        let _ = io::copy(&mut stdout, &mut io::sink());
        result.map(|_| kept)
    });
    let err_reader = thread::spawn(move || {
        let mut text = Vec::new();
        let mut stderr = stderr;
        let _ = (&mut stderr).take(MAX_STDERR).read_to_end(&mut text);
        let _ = io::copy(&mut stderr, &mut io::sink());
        String::from_utf8_lossy(&text).into_owned()
    });

    let deadline = Instant::now() + limit + GRACE;
    let mut client_killed = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                // The container's timeout should have ended it already.
                let _ = child.kill();
                client_killed = true;
                break child
                    .wait()
                    .map_err(|e| format!("podman exec did not exit: {e}"))?;
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(e) => return Err(format!("cannot wait for podman exec: {e}")),
        }
    };
    let written = writer
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("the input writer panicked")));
    let mut stdout = out_reader
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("the output reader panicked")))
        .map_err(|e| format!("cannot read podman exec's output: {e}"))?;
    let stderr = err_reader.join().unwrap_or_default();
    let stdout_cut = stdout.len() > max_stdout;
    stdout.truncate(max_stdout);
    let exit_code = status.code();
    // A command that exits without reading its input breaks the pipe, which
    // is its own business; any other write failure is a harness problem.
    if let Err(e) = written
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(format!("cannot write to podman exec: {e}"));
    }
    Ok(Exec {
        exit_code,
        stdout,
        stdout_cut,
        stderr,
        timed_out: client_killed || exit_code == Some(KILLED),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn passes_input_and_keeps_output_apart() {
        let r = run(
            sh("cat; echo oops >&2; exit 3"),
            Some(b"hello\n"),
            Duration::from_secs(5),
            100,
        )
        .unwrap();
        assert_eq!(r.stdout, b"hello\n");
        assert_eq!(r.stderr, "oops\n");
        assert_eq!(r.exit_code, Some(3));
        assert!(!r.stdout_cut && !r.timed_out && !r.success());
    }

    #[test]
    fn caps_output_without_blocking_the_command() {
        let r = run(
            sh("head -c 1000000 /dev/zero; echo done >&2"),
            None,
            Duration::from_secs(5),
            10,
        )
        .unwrap();
        assert_eq!(r.stdout.len(), 10);
        assert!(r.stdout_cut);
        assert_eq!(r.stderr, "done\n");
        assert!(r.success());
    }

    #[test]
    fn a_command_that_ignores_its_input_is_not_an_error() {
        let r = run(
            sh("exit 0"),
            Some(&vec![b'x'; 1 << 20]),
            Duration::from_secs(5),
            10,
        )
        .unwrap();
        assert!(r.success());
    }
}
