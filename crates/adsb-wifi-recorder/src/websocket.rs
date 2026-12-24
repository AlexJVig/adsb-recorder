//! A WebSocket source: a client that only reads, and connects again when a
//! connection ends.
//!
//! A connection can also die and never end: a receiver restarts, or the Wi-Fi
//! drops, with no TCP close, and a read then waits for ever. A ping cannot find
//! this out, because a Stratux's `/status` handler never reads, so it never
//! answers one. So the test is silence: a steady stream (one that the receiver
//! sends on at least each few seconds) that gives no frame for too long is
//! dead.
//!
//! A stream that is rightly silent at times cannot judge by itself. So each
//! time a steady stream loses its connection, in any way, and each time it has
//! one again, it raises a count that all the streams of a recording share. A
//! stream that is not steady is taken for dead when it is silent for as long,
//! and nothing since the count rose shows that it lives.

use std::fmt::Display;
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use adsb_recorder_core::record::{Direction, Level, Payload};
use adsb_recorder_core::session::{Sink, StopFlag};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::CloseFrame;
use tungstenite::{HandshakeError, Message, WebSocket};

use crate::{POLL, authority, is_timeout, sleep_unless_stopped};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// The wait before the first new try. It doubles up to [`LONGEST_RETRY`].
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LONGEST_RETRY: Duration = Duration::from_secs(10);

/// How long a receiver has, after its close frame, to end the connection.
const CLOSE_WAIT: Duration = Duration::from_secs(1);

/// One stream of a receiver.
pub(crate) struct Stream {
    pub address: SocketAddr,
    pub path: &'static str,
    /// The receiver sends on it at least each few seconds.
    pub steady: bool,
    /// How long no frame may come before a connection can be taken for dead.
    pub silence: Duration,
    /// How often a steady stream of this recording has lost its connection, or
    /// has one again.
    pub link_changes: Arc<AtomicU64>,
    pub sink: Sink,
    pub stop: StopFlag,
    /// Set when the receiver has answered.
    pub answered: Arc<AtomicBool>,
}

/// Why a connection ended.
enum End {
    /// The recording ends.
    Stopped,
    /// The receiver closed it, or it failed. The text says how.
    Closed(String),
    /// Nothing came on a steady stream for too long.
    Dead,
    /// A steady stream lost its connection, and nothing shows that this one,
    /// which is silent, lives.
    InDoubt,
}

impl Stream {
    /// Connects and records, again and again, until the stop flag is set.
    pub fn run(self) {
        let src = format!("ws:{}", self.path);
        let url = format!("ws://{}{}", authority(self.address), self.path);
        let mut retry = FIRST_RETRY;
        let mut connected_before = false;
        while !self.stop.is_stopped() {
            match self.connect(&url) {
                Ok(socket) => {
                    self.note(Level::Info, &src, format!("connected to {url}"));
                    self.answered.store(true, Ordering::SeqCst);
                    // Not only when it was lost: the link can die between
                    // then and now, after a message on another stream that
                    // counted as proof of that stream's life.
                    if self.steady && connected_before {
                        self.link_changes.fetch_add(1, Ordering::SeqCst);
                    }
                    connected_before = true;
                    let changes = self.link_changes.load(Ordering::SeqCst);
                    let mut watch = Watch::new(self.steady, self.silence, changes, Instant::now());
                    let end = self.read(socket, &src, &mut watch);
                    // For a steady stream the connect is not enough: a receiver
                    // that accepts and then says nothing must not be asked each
                    // 2 s for ever.
                    if watch.got_a_frame || !self.steady {
                        retry = FIRST_RETRY;
                    }
                    self.ended(end, &src);
                }
                Err(why) => {
                    self.note(Level::Warn, &src, format!("cannot connect to {url}: {why}"));
                }
            }
            sleep_unless_stopped(retry, &self.stop);
            retry = (retry * 2).min(LONGEST_RETRY);
        }
    }

    /// Tells the other streams when a steady one lost its connection, and
    /// writes down why the connection ended.
    fn ended(&self, end: End, src: &str) {
        if self.steady && !matches!(end, End::Stopped) {
            self.link_changes.fetch_add(1, Ordering::SeqCst);
        }
        let seconds = self.silence.as_secs_f64();
        match end {
            End::Stopped => {
                let text = "disconnected: the recording ends".to_owned();
                self.note(Level::Info, src, text);
            }
            End::Closed(why) => self.note(Level::Info, src, format!("disconnected: {why}")),
            End::Dead => {
                let text = format!(
                    "no message for {seconds} s: the connection is taken for dead, \
                     connecting again"
                );
                self.sink.alert(Some(src), text);
            }
            End::InDoubt => {
                let text = format!(
                    "disconnected: no message for {seconds} s, and another stream of this \
                     receiver lost its connection: connecting again"
                );
                self.note(Level::Info, src, text);
            }
        }
    }

    fn note(&self, level: Level, src: &str, text: String) {
        self.sink.note(level, Some(src), text);
    }

    fn connect(&self, url: &str) -> Result<WebSocket<TcpStream>, String> {
        let mut request = url.into_client_request().map_err(say)?;
        // Go's WebSocket server can refuse a client that names no origin.
        let origin = format!("http://{}", authority(self.address));
        let origin = HeaderValue::from_str(&origin).map_err(say)?;
        request.headers_mut().insert("Origin", origin);

        let stream = TcpStream::connect_timeout(&self.address, CONNECT_TIMEOUT).map_err(say)?;
        stream
            .set_read_timeout(Some(HANDSHAKE_TIMEOUT))
            .and_then(|()| stream.set_write_timeout(Some(WRITE_TIMEOUT)))
            .map_err(say)?;
        let (socket, _response) =
            tungstenite::client(request, stream).map_err(|error| match error {
                HandshakeError::Interrupted(_) => "the handshake timed out".to_owned(),
                HandshakeError::Failure(error) => error.to_string(),
            })?;
        // Short from here on, so that the stop flag is seen.
        socket.get_ref().set_read_timeout(Some(POLL)).map_err(say)?;
        Ok(socket)
    }

    /// Records the messages of one connection. Gives why it ended. A connection
    /// that is taken for dead is dropped with no close frame: there is nobody
    /// to answer it.
    fn read(&self, mut socket: WebSocket<TcpStream>, src: &str, watch: &mut Watch) -> End {
        let mut closing: Option<(String, Instant)> = None;
        while !self.stop.is_stopped() {
            let read = socket.read();
            // A frame of any kind, a ping too, proves that the link lives.
            if read.is_ok() {
                watch.frame(Instant::now());
            }
            match read {
                Ok(Message::Text(text)) => self.event(src, Payload::Text(text.as_str().to_owned())),
                Ok(Message::Binary(data)) => self.event(src, Payload::Bytes(data.to_vec())),
                Ok(Message::Close(frame)) => {
                    closing = Some((closed_by_receiver(frame), Instant::now() + CLOSE_WAIT));
                }
                // A ping needs nothing here: tungstenite queues the pong and
                // sends it on the next `read`, which comes at once.
                Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {}
                Err(tungstenite::Error::Io(error)) if is_timeout(&error) => {}
                Err(error) => {
                    return End::Closed(closing.map_or_else(|| error.to_string(), |(why, _)| why));
                }
            }
            match &closing {
                Some((why, deadline)) => {
                    if Instant::now() >= *deadline {
                        return End::Closed(why.clone());
                    }
                }
                // Not while closing: a receiver that says goodbye is not dead.
                None => {
                    let changes = self.link_changes.load(Ordering::SeqCst);
                    if watch.is_dead(changes, Instant::now()) {
                        return if self.steady { End::Dead } else { End::InDoubt };
                    }
                }
            }
        }
        // A polite goodbye. If it fails, the connection ends anyway.
        let _ = socket.close(None);
        End::Stopped
    }

    fn event(&self, src: &str, payload: Payload) {
        self.sink.event(src, Direction::In, None, payload);
    }
}

/// Says when one connection is to be taken for dead.
#[derive(Debug)]
struct Watch {
    steady: bool,
    silence: Duration,
    /// When the last frame came. Until there is one, when the connection was
    /// made.
    last_frame: Instant,
    got_a_frame: bool,
    /// The shared count of link changes as this connection last saw it.
    seen: u64,
    /// The count that this connection has shown it lived through.
    outlived: u64,
}

impl Watch {
    fn new(steady: bool, silence: Duration, changes: u64, now: Instant) -> Watch {
        Watch {
            steady,
            silence,
            last_frame: now,
            got_a_frame: false,
            seen: changes,
            outlived: changes,
        }
    }

    /// A frame came. It proves only that the connection lived through the
    /// changes that were seen before it. A following stream can have had a
    /// message just before the link died, and after the last one of the steady
    /// stream: were that taken for life, it would wait on a dead connection
    /// for ever.
    fn frame(&mut self, now: Instant) {
        self.last_frame = now;
        self.got_a_frame = true;
        self.outlived = self.seen;
    }

    /// True when the connection is dead. `changes` is the shared count.
    fn is_dead(&mut self, changes: u64, now: Instant) -> bool {
        self.seen = changes;
        let silent = now.saturating_duration_since(self.last_frame) >= self.silence;
        silent && (self.steady || self.seen > self.outlived)
    }
}

fn closed_by_receiver(frame: Option<CloseFrame>) -> String {
    let why = match frame {
        None => String::new(),
        Some(frame) if frame.reason.is_empty() => format!(" (code {})", u16::from(frame.code)),
        Some(frame) => {
            let code = u16::from(frame.code);
            format!(" (code {code}: {})", frame.reason.as_str())
        }
    };
    format!("the receiver closed the connection{why}")
}

fn say(error: impl Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(15);

    /// A connection made at second 0, and the time of a later second.
    fn watch(steady: bool) -> (Watch, impl Fn(u64) -> Instant) {
        let start = Instant::now();
        let watch = Watch::new(steady, LIMIT, 0, start);
        (watch, move |second| start + Duration::from_secs(second))
    }

    #[test]
    fn a_steady_stream_is_dead_after_its_silence() {
        let (mut watch, at) = watch(true);
        // Counted from the connect, and then from each frame.
        assert!(!watch.is_dead(0, at(14)));
        assert!(watch.is_dead(0, at(15)));
        watch.frame(at(16));
        assert!(!watch.is_dead(0, at(30)));
        assert!(watch.is_dead(0, at(31)));
    }

    #[test]
    fn a_following_stream_is_dead_only_after_the_count_rose() {
        let (mut watch, at) = watch(false);
        assert!(!watch.is_dead(0, at(1000)));
        assert!(watch.is_dead(1, at(1001)));
    }

    #[test]
    fn a_frame_from_just_before_the_change_does_not_save_it() {
        let (mut watch, at) = watch(false);
        watch.frame(at(10));
        assert!(!watch.is_dead(1, at(16)));
        assert!(!watch.is_dead(1, at(24)));
        assert!(watch.is_dead(1, at(25)));
    }

    #[test]
    fn a_frame_after_the_change_shows_that_the_link_lives() {
        let (mut watch, at) = watch(false);
        assert!(!watch.is_dead(1, at(5)));
        watch.frame(at(6));
        // Silent for long, and rightly so: that change is answered.
        assert!(!watch.is_dead(1, at(1000)));
        // The next one is not.
        assert!(watch.is_dead(2, at(1001)));
    }
}
