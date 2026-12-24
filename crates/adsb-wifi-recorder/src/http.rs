//! Plain HTTP/1.1, by hand, so that the file holds each request and each answer
//! byte for byte.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use adsb_recorder_core::record::{Direction, Level, Payload};
use adsb_recorder_core::session::{Sink, StopFlag};

use crate::{POLL, authority, is_timeout};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The longest wait for the next part of an answer.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// The longest wait for a whole answer, so that a receiver that sends a byte
/// now and then cannot hold the next request back for ever.
const WHOLE_TIMEOUT: Duration = Duration::from_secs(30);
/// The most bytes of an answer that are read.
const LARGEST_ANSWER: usize = 8_000_000;

/// How far one request got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Exchange {
    /// The request was written: the receiver can have acted on it.
    pub sent: bool,
    /// The whole answer came, with a status from 200 to 299.
    pub ok: bool,
}

const NOT_SENT: Exchange = Exchange {
    sent: false,
    ok: false,
};
const NOT_OK: Exchange = Exchange {
    sent: true,
    ok: false,
};

/// Sends one request and records it and its answer under
/// `http:<METHOD> <path>`. What goes wrong becomes a note. A `body` is sent as
/// JSON. A set `abort` flag stops the wait for the answer.
pub(crate) fn exchange(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&str>,
    sink: &Sink,
    abort: Option<&StopFlag>,
) -> Exchange {
    let src = format!("http:{method} {path}");
    let warn = |text: String| sink.note(Level::Warn, Some(&src), text);
    let request = request(&authority(address), method, path, body);

    let mut stream = match connect(address) {
        Ok(stream) => stream,
        Err(error) => {
            warn(format!("cannot connect: {error}"));
            return NOT_SENT;
        }
    };
    if let Err(error) = stream.write_all(&request) {
        warn(format!("cannot send the request: {error}"));
        return NOT_SENT;
    }
    sink.event(&src, Direction::Out, None, Payload::text_or_bytes(request));

    let (answer, cut) = read_answer(&mut stream, abort);
    if answer.is_empty() {
        let why = cut.unwrap_or_else(|| "the receiver closed the connection".to_owned());
        warn(format!("no answer: {why}"));
        return NOT_OK;
    }
    let status = status_code(&answer);
    sink.event(&src, Direction::In, None, Payload::text_or_bytes(answer));

    if let Some(why) = &cut {
        warn(format!("the answer may not be whole: {why}"));
    }
    match status {
        None => warn("the answer is not HTTP".to_owned()),
        Some(200..=299) => {}
        Some(code) => warn(format!("the receiver answered with status {code}")),
    }
    Exchange {
        sent: true,
        ok: cut.is_none() && matches!(status, Some(200..=299)),
    }
}

/// The bytes of a request, as they are sent.
fn request(host: &str, method: &str, path: &str, body: Option<&str>) -> Vec<u8> {
    let mut text = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
         Accept-Encoding: identity\r\n"
    );
    if let Some(body) = body {
        let length = body.len();
        text += &format!("Content-Type: application/json\r\nContent-Length: {length}\r\n");
    }
    text += "\r\n";
    text += body.unwrap_or_default();
    text.into_bytes()
}

fn connect(address: SocketAddr) -> io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
    // Short, so that the abort flag is seen. The longer limits are counted.
    stream.set_read_timeout(Some(POLL))?;
    stream.set_write_timeout(Some(READ_TIMEOUT))?;
    Ok(stream)
}

/// Reads until the receiver closes or the announced length is there. Gives what
/// came, and why it may not be all.
fn read_answer(stream: &mut impl Read, abort: Option<&StopFlag>) -> (Vec<u8>, Option<String>) {
    let mut answer = Vec::new();
    let mut buffer = [0; 16 * 1024];
    let started = Instant::now();
    let mut last_part = started;
    let cut = loop {
        match stream.read(&mut buffer) {
            Ok(0) => {
                break (announced_length(&answer).is_some_and(|n| answer.len() < n))
                    .then(|| "the receiver closed before the end".to_owned());
            }
            Ok(read) => {
                last_part = Instant::now();
                answer.extend_from_slice(&buffer[..read]);
                if answer.len() > LARGEST_ANSWER {
                    answer.truncate(LARGEST_ANSWER);
                    break Some("it is longer than 8 MB, and the rest is left out".to_owned());
                }
                // Some receivers keep the connection open in spite of the
                // request: do not wait for it to close.
                if announced_length(&answer).is_some_and(|n| answer.len() >= n) {
                    break None;
                }
            }
            Err(error) if is_timeout(&error) => {}
            Err(error) => break Some(error.to_string()),
        }
        if abort.is_some_and(StopFlag::is_stopped) {
            break Some("the recording ended".to_owned());
        }
        if last_part.elapsed() >= READ_TIMEOUT {
            break Some("nothing more came for 5 s".to_owned());
        }
        if started.elapsed() >= WHOLE_TIMEOUT {
            break Some("it took longer than 30 s".to_owned());
        }
    };
    (answer, cut)
}

/// The length in bytes of the whole answer, headers included, if its headers
/// are there and give a `Content-Length`.
fn announced_length(answer: &[u8]) -> Option<usize> {
    if !answer.starts_with(b"HTTP/") {
        return None;
    }
    let headers = answer.windows(4).position(|w| w == b"\r\n\r\n")?;
    let body = String::from_utf8_lossy(&answer[..headers])
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())?;
    (headers + 4).checked_add(body)
}

/// The status of an answer that begins as HTTP does.
fn status_code(answer: &[u8]) -> Option<u16> {
    let line = answer.split(|&b| b == b'\n').next()?;
    let line = std::str::from_utf8(line).ok()?;
    let mut parts = line.split_ascii_whitespace();
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_has_exactly_these_bytes() {
        assert_eq!(
            request("192.168.10.1", "GET", "/getStatus", None),
            b"GET /getStatus HTTP/1.1\r\nHost: 192.168.10.1\r\nConnection: close\r\n\
              Accept-Encoding: identity\r\n\r\n"
        );
        assert_eq!(
            request("192.168.4.1", "POST", "/s/?action=set", Some("{\"a\": 1}")),
            b"POST /s/?action=set HTTP/1.1\r\nHost: 192.168.4.1\r\nConnection: close\r\n\
              Accept-Encoding: identity\r\nContent-Type: application/json\r\n\
              Content-Length: 8\r\n\r\n{\"a\": 1}"
        );
    }

    #[test]
    fn the_announced_length_and_the_status() {
        let answer = b"HTTP/1.1 200 OK\r\ncontent-LENGTH:  3 \r\n\r\nab";
        assert_eq!(announced_length(answer), Some(answer.len() + 1));
        assert_eq!(status_code(answer), Some(200));
        assert_eq!(announced_length(b"HTTP/1.1 200 OK\r\nContent-Len"), None);
        assert_eq!(announced_length(b"HTTP/1.1 200 OK\r\n\r\nab"), None);
        assert_eq!(announced_length(b"junk\r\nContent-Length: 1\r\n\r\n"), None);
        assert_eq!(status_code(b"HTTP/1.0 404 Not Found\r\n\r\n"), Some(404));
        assert_eq!(status_code(b"SSH-2.0 200\r\n"), None);
        assert_eq!(status_code(b"\xff\xfe"), None);
    }

    /// Gives its parts one by one, then fails or ends.
    struct Parts(Vec<io::Result<Vec<u8>>>);

    impl Read for Parts {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let part = self.0.remove(0)?;
            buffer[..part.len()].copy_from_slice(&part);
            Ok(part.len())
        }
    }

    #[test]
    fn an_answer_that_is_cut_says_why_and_keeps_its_bytes() {
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n".to_vec();
        let mut short = Parts(vec![Ok(head.clone()), Ok(b"ab".to_vec())]);
        let (answer, cut) = read_answer(&mut short, None);
        assert_eq!(answer, [head.clone(), b"ab".to_vec()].concat());
        assert!(cut.unwrap().contains("before the end"));

        let reset = io::Error::from(io::ErrorKind::ConnectionReset);
        let mut broken = Parts(vec![Ok(b"junk".to_vec()), Err(reset)]);
        let (answer, cut) = read_answer(&mut broken, None);
        assert_eq!(answer, b"junk");
        assert!(cut.is_some());

        // The length is there: nothing more is read, so the error never comes.
        let never = io::Error::from(io::ErrorKind::ConnectionReset);
        let mut whole = Parts(vec![Ok(head), Ok(b"abcde".to_vec()), Err(never)]);
        let (answer, cut) = read_answer(&mut whole, None);
        assert!(answer.ends_with(b"abcde"));
        assert_eq!(cut, None);
    }

    #[test]
    fn an_answer_that_is_too_long_is_cut_at_the_limit() {
        struct Endless;
        impl Read for Endless {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                buffer.fill(b'x');
                Ok(buffer.len())
            }
        }
        let (answer, cut) = read_answer(&mut Endless, None);
        assert_eq!(answer.len(), LARGEST_ANSWER);
        assert!(cut.unwrap().contains("8 MB"));
    }
}
