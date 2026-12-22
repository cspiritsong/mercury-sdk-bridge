//! A small HTTP/1.1 reader and writer for the tool server. One request per connection.
//! Limits: 16 KiB of headers, 64 headers, 1 MiB of body, a body only with Content-Length.
//! The head and the body are read separately, so the caller can check the token before any
//! byte of the body is read. Each part has a total deadline, not only a time limit per read, so
//! a client that sends one byte at a time is cut off.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub const MAX_HEAD: usize = 16 * 1024;
pub const MAX_HEADERS: usize = 64;
pub const MAX_BODY: usize = 1024 * 1024;

pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    /// The Content-Length (0 when there is none).
    pub length: usize,
    pub body: Vec<u8>,
}

impl Request {
    /// The first value of a header, by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Why a request was not read. Each maps to one status code.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Malformed(&'static str),
    HeadTooLarge,
    LengthRequired,
    BodyTooLarge,
    TooSlow,
    Closed,
}

impl Refusal {
    pub fn status(&self) -> u16 {
        match self {
            Self::Malformed(_) | Self::Closed => 400,
            Self::HeadTooLarge => 431,
            Self::LengthRequired => 411,
            Self::BodyTooLarge => 413,
            Self::TooSlow => 408,
        }
    }

    pub fn text(&self) -> &'static str {
        match self {
            Self::Malformed(why) => why,
            Self::HeadTooLarge => "request headers are too large",
            Self::LengthRequired => "send the body with Content-Length; chunked bodies are not accepted",
            Self::BodyTooLarge => "request body is larger than 1 MiB",
            Self::TooSlow => "the request did not arrive in time",
            Self::Closed => "the connection closed before the request ended",
        }
    }
}

/// A stream whose next read can be given a time limit.
pub trait Timed: Read {
    fn allow(&mut self, limit: Duration) -> std::io::Result<()>;
}

impl Timed for TcpStream {
    fn allow(&mut self, limit: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(limit))
    }
}

impl Timed for &[u8] {
    fn allow(&mut self, _limit: Duration) -> std::io::Result<()> {
        Ok(())
    }
}

/// One read that must end before `deadline`.
fn read_some(stream: &mut impl Timed, chunk: &mut [u8], deadline: Instant) -> Result<usize, Refusal> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Refusal::TooSlow);
    }
    stream.allow(left).map_err(|_| Refusal::Closed)?;
    match stream.read(chunk) {
        Ok(0) => Err(Refusal::Closed),
        Ok(count) => Ok(count),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Err(Refusal::TooSlow),
        Err(_) => Err(Refusal::Closed),
    }
}

fn head_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Read the request line and the headers. `body` holds any body bytes that came with them.
pub fn read_head(stream: &mut impl Timed, deadline: Instant) -> Result<Request, Refusal> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let end = loop {
        if let Some(end) = head_end(&buffer) {
            break end;
        }
        if buffer.len() > MAX_HEAD {
            return Err(Refusal::HeadTooLarge);
        }
        let count = read_some(stream, &mut chunk, deadline)?;
        buffer.extend_from_slice(chunk.get(..count).ok_or(Refusal::Closed)?);
    };
    if end > MAX_HEAD {
        return Err(Refusal::HeadTooLarge);
    }
    let head = std::str::from_utf8(buffer.get(..end).ok_or(Refusal::Closed)?).map_err(|_| Refusal::Malformed("headers are not UTF-8"))?;
    let mut lines = head.split("\r\n");
    let first = lines.next().ok_or(Refusal::Malformed("no request line"))?;
    let mut parts = first.split(' ');
    let (Some(method), Some(path), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(Refusal::Malformed("bad request line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(Refusal::Malformed("only HTTP/1.x is spoken here"));
    }
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(Refusal::Malformed("bad header line"))?;
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
        if headers.len() > MAX_HEADERS {
            return Err(Refusal::HeadTooLarge);
        }
    }
    let mut request = Request { method: method.to_owned(), path: path.to_owned(), headers, length: 0, body: Vec::new() };
    if request.header("transfer-encoding").is_some() {
        return Err(Refusal::LengthRequired);
    }
    request.length = match request.header("content-length") {
        None => 0,
        Some(text) => text.parse::<usize>().map_err(|_| Refusal::Malformed("bad Content-Length"))?,
    };
    if request.length > MAX_BODY {
        return Err(Refusal::BodyTooLarge);
    }
    if request.method == "POST" && request.header("content-length").is_none() {
        return Err(Refusal::LengthRequired);
    }
    request.body = buffer.get(end + 4..).ok_or(Refusal::Closed)?.to_vec();
    if request.body.len() > request.length {
        return Err(Refusal::Malformed("more body bytes than Content-Length"));
    }
    Ok(request)
}

/// Read the rest of the body, up to the Content-Length, before `deadline`.
pub fn read_body(stream: &mut impl Timed, request: &mut Request, deadline: Instant) -> Result<(), Refusal> {
    let mut chunk = [0_u8; 4096];
    while request.body.len() < request.length {
        let count = read_some(stream, &mut chunk, deadline)?;
        request.body.extend_from_slice(chunk.get(..count).ok_or(Refusal::Closed)?);
        if request.body.len() > request.length {
            return Err(Refusal::Malformed("more body bytes than Content-Length"));
        }
    }
    Ok(())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        411 => "Length Required",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

/// Write one response and end the connection. `extra` holds additional header lines.
pub fn write_response(stream: &mut impl Write, status: u16, body: &str, extra: &[(&str, &str)]) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    if !body.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n", body.len()));
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn read(text: &str) -> Result<Request, Refusal> {
        let mut stream = text.as_bytes();
        let mut request = read_head(&mut stream, later())?;
        read_body(&mut stream, &mut request, later())?;
        Ok(request)
    }

    #[test]
    fn a_normal_post_is_read() {
        let text = ["POST /mcp HTTP/1.1", "Host: 127.0.0.1:9", "Content-Length: 2", "Authorization: Bearer t", "", "{}"].join("\r\n");
        let request = read(&text).unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/mcp");
        assert_eq!(request.header("authorization"), Some("Bearer t"));
        assert_eq!(request.body, b"{}");
    }

    #[test]
    fn the_head_is_read_without_waiting_for_the_body() {
        // Only the head has arrived. read_head returns, so the caller can refuse before the body.
        let mut stream: &[u8] = b"POST /mcp HTTP/1.1\r\nContent-Length: 500000\r\n\r\n";
        let request = read_head(&mut stream, later()).unwrap();
        assert_eq!(request.length, 500_000);
        assert!(request.body.is_empty());
    }

    #[test]
    fn a_passed_deadline_is_too_slow() {
        let mut stream: &[u8] = b"POST /mcp HTTP/1.1\r\n";
        assert_eq!(read_head(&mut stream, Instant::now()).err(), Some(Refusal::TooSlow));
        assert_eq!(Refusal::TooSlow.status(), 408);
    }

    #[test]
    fn limits_and_bad_requests_are_refused() {
        assert_eq!(read("POST /mcp HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n").err(), Some(Refusal::LengthRequired));
        assert_eq!(read("POST /mcp HTTP/1.1\r\n\r\n").err(), Some(Refusal::LengthRequired));
        let big = format!("POST /mcp HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
        assert_eq!(read(&big).err(), Some(Refusal::BodyTooLarge));
        let long = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD + 10));
        assert_eq!(read(&long).err(), Some(Refusal::HeadTooLarge));
        let many: String = (0..=MAX_HEADERS).map(|i| format!("X{i}: y\r\n")).collect();
        assert_eq!(read(&format!("GET / HTTP/1.1\r\n{many}\r\n")).err(), Some(Refusal::HeadTooLarge));
        assert!(matches!(read("POST /mcp HTTP/1.1\r\nContent-Length: 1\r\n\r\n{}"), Err(Refusal::Malformed(_))));
        assert_eq!(read("POST /mcp HTTP/1.1\r\nContent-Length: 5\r\n\r\n{}").err(), Some(Refusal::Closed));
        assert!(matches!(read("BREW /mcp HTCPCP/1.0\r\n\r\n"), Err(Refusal::Malformed(_))));
        assert_eq!(Refusal::BodyTooLarge.status(), 413);
    }

    #[test]
    fn responses_close_the_connection_and_carry_no_cache() {
        let mut out = Vec::new();
        write_response(&mut out, 401, "{}", &[]).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 401 Unauthorized\r\n"));
        assert!(text.contains("Connection: close\r\n") && text.contains("Cache-Control: no-store\r\n"));
        assert!(text.ends_with("\r\n\r\n{}"));
    }
}
