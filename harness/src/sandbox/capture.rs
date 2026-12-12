//! Runs a process with a deadline, keeping only the start and end of its
//! output. Reading never stops, so a process that prints without end can't
//! block on a full pipe; it is stopped by its deadline instead.

use std::collections::VecDeque;
use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// How often a running process is checked for exit.
const POLL: Duration = Duration::from_millis(10);
/// How long to wait for the output to close after the process ends.
const DRAIN: Duration = Duration::from_secs(5);

/// The start and end of a stream, and how long it was.
#[derive(Debug, Default, Clone)]
pub struct Kept {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    head_cap: usize,
    tail_cap: usize,
    total: u64,
}

impl Kept {
    pub fn new(head_cap: usize, tail_cap: usize) -> Self {
        Self {
            head_cap,
            tail_cap,
            ..Self::default()
        }
    }

    pub fn push(&mut self, mut data: &[u8]) {
        self.total = self
            .total
            .saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX));
        let room = self.head_cap.saturating_sub(self.head.len());
        let take = room.min(data.len());
        self.head.extend_from_slice(&data[..take]);
        data = &data[take..];
        if self.tail_cap == 0 || data.is_empty() {
            return;
        }
        if data.len() >= self.tail_cap {
            self.tail.clear();
            self.tail.extend(&data[data.len() - self.tail_cap..]);
            return;
        }
        let excess = (self.tail.len() + data.len()).saturating_sub(self.tail_cap);
        self.tail.drain(..excess);
        self.tail.extend(data);
    }

    /// Bytes the stream held in all.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// Bytes left out between the start and the end.
    pub fn left_out(&self) -> u64 {
        let kept = u64::try_from(self.head.len() + self.tail.len()).unwrap_or(u64::MAX);
        self.total.saturating_sub(kept)
    }

    /// The kept bytes, only valid when nothing was left out.
    pub fn whole(&self) -> Option<Vec<u8>> {
        (self.left_out() == 0).then(|| {
            let mut all = self.head.clone();
            all.extend(&self.tail);
            all
        })
    }

    /// The kept text, with a note where bytes were left out.
    pub fn text(&self) -> String {
        let mut text = String::from_utf8_lossy(&self.head).into_owned();
        let left_out = self.left_out();
        if left_out > 0 {
            text.push_str(&format!("\n[... {left_out} bytes left out ...]\n"));
        }
        let (a, b) = self.tail.as_slices();
        let mut tail = a.to_vec();
        tail.extend_from_slice(b);
        text.push_str(&String::from_utf8_lossy(&tail));
        text
    }
}

pub struct Finished {
    /// `None` when the process was killed at its deadline.
    pub status: Option<ExitStatus>,
    pub timed_out: bool,
    pub output: Kept,
    pub elapsed: Duration,
}

/// Runs `command` with no input, its standard output and error merged.
///
/// At the deadline `on_timeout` runs first (it stops whatever the process
/// started elsewhere), then the process is killed.
///
/// # Errors
///
/// Fails if the process can't be started or waited for.
pub fn run(
    mut command: Command,
    limit: Duration,
    head_cap: usize,
    tail_cap: usize,
    on_timeout: impl FnOnce(),
) -> io::Result<Finished> {
    let (reader, writer) = io::pipe()?;
    command
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    let start = Instant::now();
    let child = command.spawn()?;
    // The command holds the pipe's write ends; drop them so the reader sees
    // the end of the output once the child and its children are done.
    drop(command);

    let kept = Arc::new(Mutex::new(Kept::new(head_cap, tail_cap)));
    let (done_tx, done_rx) = mpsc::channel();
    let shared = Arc::clone(&kept);
    thread::spawn(move || {
        read_all(reader, &shared);
        // The receiver may have stopped waiting.
        let _ = done_tx.send(());
    });

    let (status, timed_out) = wait(child, start + limit, on_timeout)?;
    // A process left running in the background could keep the pipe open;
    // don't wait for it forever.
    let _ = done_rx.recv_timeout(DRAIN);
    let output = kept.lock().map(|k| k.clone()).unwrap_or_default();
    Ok(Finished {
        status,
        timed_out,
        output,
        elapsed: start.elapsed(),
    })
}

fn read_all(mut reader: io::PipeReader, kept: &Mutex<Kept>) {
    let mut buf = vec![0; 64 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => match kept.lock() {
                Ok(mut kept) => kept.push(&buf[..n]),
                Err(_) => return,
            },
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

fn wait(
    mut child: Child,
    deadline: Instant,
    on_timeout: impl FnOnce(),
) -> io::Result<(Option<ExitStatus>, bool)> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((Some(status), false));
        }
        if Instant::now() >= deadline {
            on_timeout();
            // The process may have exited on its own meanwhile; kill then
            // returns an error, which is ignored; wait reaps it either way.
            let _ = child.kill();
            child.wait()?;
            return Ok((None, true));
        }
        thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_start_and_end() {
        let mut kept = Kept::new(4, 3);
        kept.push(b"abcdefgh");
        kept.push(b"ij");
        assert_eq!(kept.total(), 10);
        assert_eq!(kept.left_out(), 3);
        assert_eq!(kept.text(), "abcd\n[... 3 bytes left out ...]\nhij");
        assert_eq!(kept.whole(), None);
    }

    #[test]
    fn short_output_is_whole() {
        let mut kept = Kept::new(4, 4);
        kept.push(b"abc");
        kept.push(b"defg");
        assert_eq!(kept.whole().as_deref(), Some(&b"abcdefg"[..]));
        assert_eq!(kept.text(), "abcdefg");
    }

    #[test]
    fn head_only_marks_the_cut() {
        let mut kept = Kept::new(2, 0);
        kept.push(b"abcd");
        assert_eq!(kept.left_out(), 2);
        assert_eq!(kept.text(), "ab\n[... 2 bytes left out ...]\n");
    }

    #[test]
    fn merges_output_and_reports_status() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo out; echo err >&2; exit 3"]);
        let done = run(command, Duration::from_secs(10), 100, 0, || {}).unwrap();
        assert_eq!(done.status.and_then(|s| s.code()), Some(3));
        assert!(!done.timed_out);
        let text = done.output.text();
        assert!(text.contains("out\n") && text.contains("err\n"), "{text}");
    }

    #[test]
    fn endless_output_is_capped_and_stopped() {
        let mut command = Command::new("yes");
        command.arg("y");
        let mut called = false;
        let done = run(command, Duration::from_millis(300), 10, 10, || {
            called = true
        })
        .unwrap();
        assert!(done.timed_out && called);
        assert!(done.status.is_none());
        assert!(done.output.total() > 20);
        assert!(done.output.text().len() < 80);
    }

    #[test]
    fn a_background_child_holding_the_output_does_not_block() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 6 & echo started"]);
        let started = Instant::now();
        let done = run(command, Duration::from_secs(10), 100, 0, || {}).unwrap();
        assert_eq!(done.status.and_then(|s| s.code()), Some(0));
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(done.output.text().contains("started"));
    }
}
