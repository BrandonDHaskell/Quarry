//! Test helpers: scratch folders and a scripted stand-in for the model server.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};

/// A scratch folder, removed when dropped.
pub struct Scratch(PathBuf);

impl Scratch {
    #[expect(
        clippy::new_without_default,
        reason = "making a folder on disk isn't a default value"
    )]
    pub fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "quarry-test-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn write(&self, name: &str, contents: impl AsRef<[u8]>) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The installed ripgrep, which the tool tests need.
pub fn ripgrep() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("rg"))
        .find(|candidate| candidate.is_file())
        .expect("ripgrep must be installed to run these tests")
}

/// What the fake server does with one chat request.
pub enum Scripted {
    /// A streamed reply: these chunks, then `[DONE]`.
    Stream(Vec<Value>),
    /// A streamed reply with no `[DONE]`, as if the server died mid-reply.
    Cut(Vec<Value>),
    Status(u16, &'static str),
    /// Accept the request and never answer.
    Silent,
    /// Close the connection without answering.
    Close,
    /// A chunked reply, as vLLM streams: the headers at once, then nothing
    /// for `before`, then the chunks `gap` apart, then `[DONE]`.
    Slow {
        before: Duration,
        gap: Duration,
        chunks: Vec<Value>,
    },
    /// The headers and these chunks, then silence with the connection open.
    Stall(Vec<Value>),
}

/// Serves `GET /models` and `GET /metrics`, and plays back one scripted
/// answer per chat request.
pub struct FakeServer {
    pub url: String,
    requests: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    address: String,
    thread: Option<JoinHandle<()>>,
}

impl FakeServer {
    pub fn start(script: Vec<Scripted>, max_model_len: u64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let requests = Arc::clone(&requests);
            let stop = Arc::clone(&stop);
            thread::spawn(move || serve(&listener, script, max_model_len, &requests, &stop))
        };
        Self {
            url: format!("http://{address}/v1"),
            requests,
            stop,
            address,
            thread: Some(thread),
        }
    }

    /// The bodies of the chat requests received so far.
    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the thread blocked in accept.
        let _ = TcpStream::connect(&self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(
    listener: &TcpListener,
    script: Vec<Scripted>,
    max_model_len: u64,
    requests: &Mutex<Vec<Value>>,
    stop: &AtomicBool,
) {
    let mut script = script.into_iter();
    // Silent connections stay open until the server stops.
    let mut held = Vec::new();
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(mut stream) = stream else { continue };
        let Some((path, body)) = read_request(&mut stream) else {
            continue;
        };
        if path == "/metrics" {
            // A stand-in counter: one preemption per chat request so far.
            let n = requests.lock().unwrap().len();
            let page = format!(
                "# TYPE vllm:num_preemptions counter\n\
                 vllm:num_preemptions_total{{engine=\"0\"}} {n}.0\n\
                 vllm:kv_cache_usage_perc{{engine=\"0\"}} 0.5\n"
            );
            respond(&mut stream, 200, "text/plain", &page);
            continue;
        }
        if path.ends_with("/models") {
            let models = json!({"data": [{"id": "fake", "max_model_len": max_model_len}]});
            respond(&mut stream, 200, "application/json", &models.to_string());
            continue;
        }
        requests
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
        match script.next() {
            Some(Scripted::Stream(chunks)) => {
                respond(&mut stream, 200, "text/event-stream", &sse(&chunks, true));
            }
            Some(Scripted::Cut(chunks)) => {
                respond(&mut stream, 200, "text/event-stream", &sse(&chunks, false));
            }
            Some(Scripted::Status(code, text)) => respond(&mut stream, code, "text/plain", text),
            Some(Scripted::Silent) => held.push(stream),
            Some(Scripted::Close) => drop(stream),
            Some(Scripted::Slow {
                before,
                gap,
                chunks,
            }) => {
                let _ = stream.write_all(CHUNKED_HEAD.as_bytes());
                thread::sleep(before);
                for (n, chunk) in chunks.iter().enumerate() {
                    if n > 0 {
                        thread::sleep(gap);
                    }
                    write_chunk(&mut stream, &format!("data: {chunk}\n\n"));
                }
                write_chunk(&mut stream, "data: [DONE]\n\n");
                let _ = stream.write_all(b"0\r\n\r\n");
            }
            Some(Scripted::Stall(chunks)) => {
                let _ = stream.write_all(CHUNKED_HEAD.as_bytes());
                for chunk in &chunks {
                    write_chunk(&mut stream, &format!("data: {chunk}\n\n"));
                }
                held.push(stream);
            }
            None => respond(&mut stream, 500, "text/plain", "the script has ended"),
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let path = line.split_whitespace().nth(1)?.to_owned();
    let mut length = 0;
    loop {
        line.clear();
        reader.read_line(&mut line).ok()?;
        if line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some((path, body))
}

fn respond(stream: &mut TcpStream, code: u16, kind: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {code} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
}

const CHUNKED_HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";

fn write_chunk(stream: &mut TcpStream, text: &str) {
    let _ = stream.write_all(format!("{:x}\r\n{text}\r\n", text.len()).as_bytes());
    let _ = stream.flush();
}

fn sse(chunks: &[Value], done: bool) -> String {
    let mut out: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    if done {
        out.push_str("data: [DONE]\n\n");
    }
    out
}

/// A chunk carrying answer text.
pub fn content(text: &str) -> Value {
    json!({"choices": [{"delta": {"content": text}}]})
}

/// A chunk carrying one whole tool call at position `index`.
pub fn call(index: usize, name: &str, arguments: &Value) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [{
        "index": index,
        "id": format!("call-{index}"),
        "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()},
    }]}}]})
}

/// The last chunks of a reply: why it ended, and its token counts.
pub fn end(reason: &str, prompt: u64, completion: u64) -> [Value; 2] {
    [
        json!({"choices": [{"delta": {}, "finish_reason": reason}]}),
        json!({"choices": [], "usage": {"prompt_tokens": prompt, "completion_tokens": completion}}),
    ]
}
