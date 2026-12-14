//! A small HTTP/1.1 client for the one streamed request the harness makes,
//! a chat completion, so the read timeout can change mid-reply.
//!
//! Before the first `data:` line the server may be waiting its turn behind
//! other agents' requests, or reading a long prompt, and sends nothing; that
//! wait gets the longer `first_data` timeout. After it, a silence longer
//! than `idle` means the server has stopped answering. Both are capped by
//! the request's deadline. `ureq` fixes its read timeout when a request
//! starts, so it can't do this.
//!
//! Only plain `http://` is supported: the model server is reached on
//! loopback, never through a proxy.

use std::cell::Cell;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::rc::Rc;
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
/// Longest status line or header line, and most header lines.
const MAX_HEADER_LINE: u64 = 8 * 1024;
const MAX_HEADERS: usize = 100;
/// Longest chunk-size line in a chunked body.
const MAX_CHUNK_LINE: u64 = 1024;

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// Silence allowed before the first data arrives.
    pub first_data: Duration,
    /// Silence allowed after it.
    pub idle: Duration,
    /// When the whole request must end.
    pub deadline: Option<Instant>,
}

/// What went wrong, split by whether any of the reply had arrived.
#[derive(Debug)]
pub enum Failure {
    /// The connection failed before the server answered: safe to retry.
    BeforeReply(io::Error),
    /// The request was sent but the answer didn't come or was broken.
    Transport(io::Error),
    Malformed(String),
}

/// A response whose body is still being read.
pub struct Response {
    pub status: u16,
    pub body: Box<dyn BufRead>,
    /// Set once the first data has arrived; from then on reads use the
    /// `idle` timeout.
    pub got_data: Rc<Cell<bool>>,
}

/// Where a URL points.
struct Target {
    /// `host:port` as written, for the Host header.
    authority: String,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Result<Target, Failure> {
    let rest = url.strip_prefix("http://").ok_or_else(|| {
        Failure::Malformed(format!(
            "the model server URL must start with http:// (it is reached on loopback): {url}"
        ))
    })?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let bad = || Failure::Malformed(format!("cannot read the host and port in {url}"));
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let (host, after) = inner.split_once(']').ok_or_else(bad)?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().map_err(|_| bad())?,
            None if after.is_empty() => 80,
            None => return Err(bad()),
        };
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, p)) => (host, p.parse().map_err(|_| bad())?),
            None => (authority, 80),
        }
    };
    if host.is_empty() || authority.contains('@') || path.contains(['\r', '\n', ' ']) {
        return Err(bad());
    }
    Ok(Target {
        authority: authority.to_owned(),
        host: host.to_owned(),
        port,
        path: path.to_owned(),
    })
}

/// Sends a JSON POST and reads the response's status and headers.
///
/// # Errors
///
/// [`Failure::BeforeReply`] when the connection fails before any answer,
/// [`Failure::Transport`] for a timeout or a lost connection after the
/// request was sent, [`Failure::Malformed`] for a bad URL or response.
pub fn post_json(url: &str, body: &[u8], t: Timeouts) -> Result<Response, Failure> {
    let target = parse_url(url)?;
    let addrs: Vec<_> = (target.host.as_str(), target.port)
        .to_socket_addrs()
        .map_err(Failure::BeforeReply)?
        .collect();
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no address for the host");
    let mut stream = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = e,
        }
    }
    let stream = stream.ok_or(Failure::BeforeReply(last))?;
    stream
        .set_write_timeout(Some(WRITE_TIMEOUT))
        .map_err(Failure::BeforeReply)?;
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n\
         Accept: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        target.path,
        target.authority,
        body.len()
    );
    let mut writer = &stream;
    writer
        .write_all(head.as_bytes())
        .and_then(|()| writer.write_all(body))
        .and_then(|()| writer.flush())
        .map_err(|e| {
            if before_reply(&e) {
                Failure::BeforeReply(e)
            } else {
                Failure::Transport(e)
            }
        })?;

    let got_data = Rc::new(Cell::new(false));
    let conn = Timed {
        stream,
        timeouts: t,
        got_data: Rc::clone(&got_data),
        read_any: false,
    };
    let mut reader = BufReader::new(conn);
    let status = read_status(&mut reader)?;
    let framing = read_headers(&mut reader)?;
    let body: Box<dyn BufRead> = match framing {
        Framing::Chunked => Box::new(BufReader::new(Chunked::new(reader))),
        Framing::Length(n) => Box::new(reader.take(n)),
        Framing::Close => Box::new(reader),
    };
    Ok(Response {
        status,
        body,
        got_data,
    })
}

/// Errors that show the server never took the request, as when it is
/// starting or restarting.
fn before_reply(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
    )
}

/// The socket, with the read timeout chosen before every read.
struct Timed {
    stream: TcpStream,
    timeouts: Timeouts,
    got_data: Rc<Cell<bool>>,
    /// Whether any byte of the response has arrived.
    read_any: bool,
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (mut wait, phase) = if self.got_data.get() {
            (self.timeouts.idle, "after the reply started")
        } else {
            (self.timeouts.first_data, "before the reply started")
        };
        if let Some(deadline) = self.timeouts.deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the request reached its deadline",
                ));
            }
            wait = wait.min(left);
        }
        // A zero timeout is refused by the socket; anything shorter than a
        // millisecond is rounded up.
        self.stream
            .set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
        match self.stream.read(buf) {
            Ok(n) => {
                self.read_any |= n > 0;
                Ok(n)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "the model server sent nothing for {:.0} seconds {phase}",
                        wait.as_secs_f64()
                    ),
                ))
            }
            Err(e) => Err(e),
        }
    }
}

fn read_line_capped(reader: &mut impl BufRead, cap: u64) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    reader.take(cap).read_until(b'\n', &mut line)?;
    Ok(line)
}

fn read_status(reader: &mut BufReader<Timed>) -> Result<u16, Failure> {
    let line = read_line_capped(reader, MAX_HEADER_LINE).map_err(|e| {
        if !reader.get_ref().read_any && before_reply(&e) {
            Failure::BeforeReply(e)
        } else {
            Failure::Transport(e)
        }
    })?;
    if line.is_empty() {
        // Closed without answering, as a server that is starting does.
        return Err(Failure::BeforeReply(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the server closed the connection without answering",
        )));
    }
    let text = String::from_utf8_lossy(&line);
    let mut parts = text.split_whitespace();
    match (
        parts.next(),
        parts.next().and_then(|c| c.parse::<u16>().ok()),
    ) {
        (Some(version), Some(code)) if version.starts_with("HTTP/1.") => Ok(code),
        _ => Err(Failure::Malformed(format!(
            "not an HTTP status line: {:?}",
            text.trim_end()
        ))),
    }
}

enum Framing {
    Chunked,
    Length(u64),
    Close,
}

fn read_headers(reader: &mut impl BufRead) -> Result<Framing, Failure> {
    let mut chunked = false;
    let mut length = None;
    for _ in 0..MAX_HEADERS {
        let line = read_line_capped(reader, MAX_HEADER_LINE).map_err(Failure::Transport)?;
        if !line.ends_with(b"\n") {
            return Err(Failure::Malformed(
                "a response header is too long or cut off".to_owned(),
            ));
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end();
        if text.is_empty() {
            return Ok(if chunked {
                Framing::Chunked
            } else if let Some(n) = length {
                Framing::Length(n)
            } else {
                Framing::Close
            });
        }
        let Some((name, value)) = text.split_once(':') else {
            return Err(Failure::Malformed(format!("bad response header: {text:?}")));
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.to_ascii_lowercase().ends_with("chunked");
        } else if name.eq_ignore_ascii_case("content-length") {
            length = Some(
                value
                    .parse()
                    .map_err(|_| Failure::Malformed(format!("bad Content-Length: {value:?}")))?,
            );
        }
    }
    Err(Failure::Malformed("too many response headers".to_owned()))
}

/// Decodes a chunked body.
struct Chunked<R> {
    inner: R,
    /// Bytes left in the current chunk.
    left: u64,
    done: bool,
}

impl<R: BufRead> Chunked<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            left: 0,
            done: false,
        }
    }

    fn bad(text: &str) -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad chunked body: {text}"),
        )
    }

    /// Reads the next chunk's size line; 0 means the body has ended.
    fn next_size(&mut self) -> io::Result<u64> {
        let line = read_line_capped(&mut self.inner, MAX_CHUNK_LINE)?;
        if line.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the body ended before its last chunk",
            ));
        }
        if !line.ends_with(b"\n") {
            return Err(Self::bad("a chunk size line is too long"));
        }
        let text = String::from_utf8_lossy(&line);
        let size = text.trim_end().split(';').next().unwrap_or("").trim();
        u64::from_str_radix(size, 16).map_err(|_| Self::bad(&format!("chunk size {size:?}")))
    }

    fn expect_line_end(&mut self) -> io::Result<()> {
        let line = read_line_capped(&mut self.inner, 2)?;
        if line == b"\r\n" || line == b"\n" {
            Ok(())
        } else {
            Err(Self::bad("a chunk doesn't end with a line break"))
        }
    }
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            let size = self.next_size()?;
            if size == 0 {
                // Trailers, if any, end with an empty line.
                for _ in 0..MAX_HEADERS {
                    let line = read_line_capped(&mut self.inner, MAX_HEADER_LINE)?;
                    if line.is_empty() || line == b"\r\n" || line == b"\n" {
                        self.done = true;
                        return Ok(0);
                    }
                }
                return Err(Self::bad("too many trailers"));
            }
            self.left = size;
        }
        let want = usize::try_from(self.left)
            .unwrap_or(usize::MAX)
            .min(buf.len());
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the body ended inside a chunk",
            ));
        }
        self.left -= n as u64;
        if self.left == 0 {
            self.expect_line_end()?;
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(raw: &str) -> io::Result<String> {
        let mut out = String::new();
        Chunked::new(raw.as_bytes()).read_to_string(&mut out)?;
        Ok(out)
    }

    #[test]
    fn decodes_chunked_bodies() {
        assert_eq!(
            decode("5\r\nhello\r\n7;ext=1\r\n, world\r\n0\r\n\r\n").unwrap(),
            "hello, world"
        );
        assert_eq!(decode("0\r\nX-Trailer: 1\r\n\r\n").unwrap(), "");
        assert!(decode("5\r\nhel").is_err(), "ends inside a chunk");
        assert!(decode("5\r\nhello\r\n").is_err(), "no last chunk");
        assert!(decode("zz\r\nhello\r\n0\r\n\r\n").is_err(), "bad size");
        assert!(
            decode("2\r\nhello\r\n0\r\n\r\n").is_err(),
            "chunk longer than its size"
        );
    }

    #[test]
    fn reads_urls_for_loopback_servers() {
        let t = parse_url("http://127.0.0.1:8000/v1/chat/completions").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("127.0.0.1", 8000));
        assert_eq!(t.path, "/v1/chat/completions");
        assert_eq!(t.authority, "127.0.0.1:8000");
        let t = parse_url("http://[::1]:9/x").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("::1", 9));
        assert_eq!(parse_url("http://localhost").unwrap().port, 80);
        for bad in [
            "https://127.0.0.1:8000/v1",
            "http://:8000/v1",
            "http://127.0.0.1:x/v1",
            "http://user@127.0.0.1/v1",
            "http://127.0.0.1/a b",
        ] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_the_status_and_framing() {
        let mut r =
            "Content-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n".as_bytes();
        assert!(matches!(read_headers(&mut r), Ok(Framing::Chunked)));
        let mut r = "Content-Length: 12\r\n\r\n".as_bytes();
        assert!(matches!(read_headers(&mut r), Ok(Framing::Length(12))));
        let mut r = "Connection: close\r\n\r\n".as_bytes();
        assert!(matches!(read_headers(&mut r), Ok(Framing::Close)));
        let mut r = "Content-Length: twelve\r\n\r\n".as_bytes();
        assert!(read_headers(&mut r).is_err());
        let mut r = "no colon\r\n\r\n".as_bytes();
        assert!(read_headers(&mut r).is_err());
    }
}
