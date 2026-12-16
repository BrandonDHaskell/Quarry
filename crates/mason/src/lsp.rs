//! A small client for the Language Server Protocol, which clangd speaks over
//! its standard input and output. It knows only what `symbol` needs.
//!
//! The server runs in the agent's container and reads code the agent wrote,
//! so its messages are untrusted: their number and size are capped, and
//! every wait has a deadline.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const MAX_MESSAGE: usize = 16 * 1024 * 1024;
/// All messages of one conversation together.
const MAX_TOTAL: usize = 64 * 1024 * 1024;
const MAX_HEADER: u64 = 1024;
/// How long past the deadline the server gets to be gone. The container's
/// `timeout` has killed it by then.
const EXIT_GRACE: Duration = Duration::from_secs(15);

/// One conversation with a server.
pub struct Client {
    child: Child,
    /// `None` once the conversation is over, which closes the server's input.
    input: Option<Sender<Vec<u8>>>,
    messages: Receiver<Result<Value, String>>,
    next_id: u64,
    deadline: Instant,
    /// Whether the server has said it finished indexing.
    indexed: bool,
}

impl Client {
    /// Starts `command` and introduces itself. Every later wait ends at
    /// `limit` from now.
    ///
    /// # Errors
    ///
    /// Fails if the command can't start or doesn't answer as a server.
    pub fn start(mut command: Command, limit: Duration) -> Result<Self, String> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start the language server: {e}"))?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        // Threads for both pipes, so a server that stops reading or writes
        // too much can't block the harness. Both end when the server does.
        let (input, outgoing) = channel::<Vec<u8>>();
        thread::spawn(move || {
            for bytes in outgoing {
                if stdin
                    .write_all(&bytes)
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break; // the server ended; the reader reports it
                }
            }
        });
        let (incoming, messages) = channel();
        thread::spawn(move || {
            let mut from = BufReader::new(stdout);
            let mut total = 0;
            loop {
                let message = read_message(&mut from, &mut total);
                let failed = message.is_err();
                if incoming.send(message).is_err() || failed {
                    break;
                }
            }
            // Drain, so a server past the cap can still exit by itself.
            let _ = io::copy(&mut from, &mut io::sink());
        });
        let mut client = Self {
            child,
            input: Some(input),
            messages,
            next_id: 0,
            deadline: Instant::now() + limit,
            indexed: false,
        };
        client.call(
            "initialize",
            &json!({
                "processId": null,
                "rootUri": "file:///w",
                "capabilities": {"window": {"workDoneProgress": true}},
            }),
        )?;
        client.notify("initialized", &json!({}));
        Ok(client)
    }

    /// Sends a request and waits for its answer.
    ///
    /// # Errors
    ///
    /// Fails if the server reports an error, ends, breaks the protocol or
    /// doesn't answer before the deadline.
    pub fn call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut message = self.receive()?;
            if message.get("method").is_some() {
                self.handle(&message);
            } else if message["id"] == id {
                if let Some(error) = message.get("error") {
                    let why = error["message"].as_str().unwrap_or("no reason given");
                    return Err(format!("the language server refused {method}: {why}"));
                }
                return Ok(message["result"].take());
            }
        }
    }

    pub fn notify(&mut self, method: &str, params: &Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Waits until the server has loaded its index and read what changed
    /// since it was made. Before that it answers "nothing found".
    ///
    /// # Errors
    ///
    /// As for [`Client::call`].
    pub fn wait_for_index(&mut self) -> Result<(), String> {
        while !self.indexed {
            let message = self.receive()?;
            self.handle(&message);
        }
        Ok(())
    }

    /// Ends the conversation and waits for the server to exit, so nothing of
    /// it is left running beside the agent's next command.
    pub fn stop(mut self) {
        if self.input.is_some() && self.call("shutdown", &Value::Null).is_ok() {
            self.notify("exit", &Value::Null);
        }
        // Dropping the client closes the input and waits.
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        let frame = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        if let Some(input) = &self.input {
            // Fails only once the server has ended, which `receive` reports.
            let _ = input.send(frame.into_bytes());
        }
    }

    fn receive(&mut self) -> Result<Value, String> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        match self.messages.recv_timeout(left) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => {
                Err("the language server took too long to answer".to_owned())
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err("the language server ended early".to_owned())
            }
        }
    }

    /// Takes in a message that isn't an answer.
    fn handle(&mut self, message: &Value) {
        if message["method"] == "$/progress"
            && message["params"]["token"] == "backgroundIndexProgress"
            && message["params"]["value"]["kind"] == "end"
        {
            self.indexed = true;
        }
        // A request from the server, such as to show progress, needs a reply.
        if let Some(id) = message.get("id") {
            self.send(&json!({"jsonrpc": "2.0", "id": id, "result": null}));
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.input = None;
        let until = self.deadline + EXIT_GRACE;
        while Instant::now() < until {
            match self.child.try_wait() {
                Ok(None) => thread::sleep(Duration::from_millis(5)),
                Ok(Some(_)) | Err(_) => return,
            }
        }
        let _ = self.child.kill(); // the container removes what's inside it
        let _ = self.child.wait();
    }
}

/// Reads one message, adding its size to `total`.
fn read_message(from: &mut impl BufRead, total: &mut usize) -> Result<Value, String> {
    let mut length = None;
    loop {
        let mut line = Vec::new();
        from.take(MAX_HEADER)
            .read_until(b'\n', &mut line)
            .map_err(|e| format!("cannot read from the language server: {e}"))?;
        if line.is_empty() {
            return Err("the language server ended early".to_owned());
        }
        if line.last() != Some(&b'\n') {
            return Err("the language server sent a bad header".to_owned());
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length.ok_or("the language server sent a message without its length")?;
    *total = total.saturating_add(length);
    if length > MAX_MESSAGE || *total > MAX_TOTAL {
        return Err("the language server's answer is too large".to_owned());
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body)
        .map_err(|_| "the language server ended in the middle of a message".to_owned())?;
    serde_json::from_slice(&body)
        .map_err(|e| format!("the language server sent something other than JSON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8]) -> Result<Value, String> {
        read_message(&mut BufReader::new(bytes), &mut 0)
    }

    fn frame(message: &Value) -> String {
        let body = message.to_string();
        format!("Content-Length: {}\\r\\n\\r\\n{body}", body.len())
    }

    /// A server that prints `messages` at once and then reads its input to
    /// the end, so the client's first request has ID 1.
    fn server(messages: &[Value]) -> Command {
        let text: String = messages.iter().map(frame).collect();
        let mut c = Command::new("sh");
        c.args(["-c", "printf \"$1\"; cat >/dev/null", "sh", &text]);
        c
    }

    #[test]
    fn reads_a_message_with_other_headers() {
        let text = b"Content-Type: x\r\ncontent-length: 7\r\n\r\n{\"a\":1}rest";
        assert_eq!(read(text).unwrap(), json!({"a": 1}));
    }

    #[test]
    fn refuses_broken_and_oversized_messages() {
        for (bytes, want) in [
            (&b""[..], "ended early"),
            (b"Content-Length: 3\r\n", "ended early"),
            (b"X: 1\r\n\r\n{}", "without its length"),
            (b"Content-Length: -1\r\n\r\n{}", "without its length"),
            (b"Content-Length: 99999999999\r\n\r\n{}", "too large"),
            (b"Content-Length: 9\r\n\r\n{}", "middle of a message"),
            (b"Content-Length: 2\r\n\r\nhi", "other than JSON"),
        ] {
            let e = read(bytes).unwrap_err();
            assert!(e.contains(want), "{e}");
        }
        let long = vec![b'x'; 5000];
        assert!(read(&long).unwrap_err().contains("bad header"));
        let mut total = MAX_TOTAL - 1;
        let e = read_message(&mut &b"Content-Length: 2\r\n\r\n{}"[..], &mut total).unwrap_err();
        assert!(e.contains("too large"), "{e}");
    }

    #[test]
    fn waits_for_the_index_and_matches_answers_to_requests() {
        let progress = |kind: &str| {
            json!({"method": "$/progress", "params":
                {"token": "backgroundIndexProgress", "value": {"kind": kind}}})
        };
        let command = server(&[
            json!({"id": 1, "result": {}}),
            json!({"id": 0, "method": "window/workDoneProgress/create", "params": {}}),
            progress("begin"),
            progress("end"),
            json!({"id": 9, "result": "not this one"}),
            json!({"id": 2, "result": "this one"}),
            json!({"id": 3, "error": {"message": "no"}}),
        ]);
        let mut client = Client::start(command, Duration::from_secs(10)).unwrap();
        client.wait_for_index().unwrap();
        assert_eq!(client.call("a", &json!({})).unwrap(), "this one");
        assert!(client.call("b", &json!({})).unwrap_err().ends_with("b: no"));
    }

    #[test]
    fn a_silent_server_ends_at_the_deadline() {
        let mut client = Client::start(
            server(&[json!({"id": 1, "result": {}})]),
            Duration::from_millis(300),
        )
        .unwrap();
        let e = client.wait_for_index().unwrap_err();
        assert!(e.contains("too long"), "{e}");
    }

    #[test]
    fn a_server_that_ends_is_an_error() {
        let Err(e) = Client::start(Command::new("true"), Duration::from_secs(10)) else {
            panic!("started");
        };
        assert!(e.contains("ended early"), "{e}");
    }
}
