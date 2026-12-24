//! A simulated receiver on 127.0.0.1, and a whole recording run inside the
//! test process. Every port is chosen by the system.

// Each test file is a program of its own, and uses a part of this.
#![allow(dead_code)]

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use adsb_recorder_core::gdl90::encode_frame;
use adsb_recorder_core::reader::RecordingReader;
use adsb_recorder_core::record::{Direction, Event, Footer, Header, Note, Record};
use adsb_recorder_core::session::{StatusMode, StopFlag, Summary};
use adsb_wifi_recorder::{Config, Profile, Recorder};
use tungstenite::{Message, WebSocket};

/// The longest that a test waits for something that should happen.
const PATIENCE: Duration = Duration::from_secs(20);

/// A folder of its own, removed at the end of the test.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> Folder {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!(
            "adsbrec-wifi-{}-{}-{nanos}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    pub fn file(&self) -> PathBuf {
        self.0.join("recording.jsonl")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One request that the simulated receiver got.
#[derive(Clone, Debug)]
pub struct Request {
    /// The request line and the headers, with the empty line that ends them.
    pub head: String,
    pub body: String,
}

impl Request {
    pub fn line(&self) -> &str {
        self.head.lines().next().unwrap_or_default()
    }

    pub fn path(&self) -> &str {
        self.line().split(' ').nth(1).unwrap_or_default()
    }
}

/// What the simulated receiver does with an HTTP request.
pub enum Answer {
    /// Sends these bytes and closes the connection.
    Close(Vec<u8>),
    /// Sends these bytes and keeps the connection open.
    Keep(Vec<u8>),
}

/// What the simulated receiver does with one WebSocket connection.
pub struct Script {
    pub send: Vec<Message>,
    pub then: Then,
}

/// What comes after `send`. But for `Close`, it then listens until the client
/// goes.
pub enum Then {
    /// Closes the connection.
    Close,
    /// Pings one time, and says nothing more.
    Stay,
    /// Says nothing more, not even a ping.
    Mute,
    /// Pings, and sends this message one time, after this long.
    Once(Duration, Message),
    /// Pings, and sends this message again and again, this far apart.
    Repeat(Duration, Message),
}

impl Script {
    pub fn stay(send: Vec<Message>) -> Script {
        Script {
            send,
            then: Then::Stay,
        }
    }

    pub fn repeat(every: Duration, message: Message) -> Script {
        Script {
            send: Vec::new(),
            then: Then::Repeat(every, message),
        }
    }
}

type Http = dyn Fn(&Request) -> Answer + Send + Sync;
/// The path, and the number of earlier connections to it.
type Ws = dyn Fn(&str, usize) -> Script + Send + Sync;

#[derive(Default)]
struct Seen {
    requests: Mutex<Vec<Request>>,
    /// Every message that the client sent over a WebSocket, but pongs and
    /// closes.
    from_client: Mutex<Vec<String>>,
    pongs: AtomicUsize,
    /// Close frames that the client sent.
    closes: AtomicUsize,
    connections: Mutex<HashMap<String, usize>>,
    /// The WebSocket connections that are over, for each path.
    ended: Mutex<HashMap<String, usize>>,
    stop: AtomicBool,
}

/// HTTP and WebSocket on one port, as a receiver has them.
pub struct Sim {
    pub port: u16,
    seen: Arc<Seen>,
}

impl Sim {
    pub fn start(
        http: impl Fn(&Request) -> Answer + Send + Sync + 'static,
        ws: impl Fn(&str, usize) -> Script + Send + Sync + 'static,
    ) -> Sim {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Seen::default());
        let (http, ws): (Arc<Http>, Arc<Ws>) = (Arc::new(http), Arc::new(ws));
        let shared = Arc::clone(&seen);
        thread::spawn(move || {
            while !shared.stop.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let (seen, http, ws) = (Arc::clone(&shared), Arc::clone(&http), Arc::clone(&ws));
                thread::spawn(move || serve(stream, &seen, &*http, &*ws));
            }
        });
        Sim { port, seen }
    }

    /// A receiver that answers every request and says nothing on its streams.
    pub fn quiet() -> Sim {
        Sim::start(|_| Answer::Close(ok("{}")), |_, _| Script::stay(Vec::new()))
    }

    pub fn requests(&self) -> Vec<Request> {
        self.seen.requests.lock().unwrap().clone()
    }

    /// The request lines, sorted: they come from several threads.
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .requests()
            .iter()
            .map(|r| r.line().to_owned())
            .collect();
        lines.sort();
        lines
    }

    /// The bodies of the POST requests, in their order.
    pub fn posted(&self) -> Vec<String> {
        self.requests()
            .iter()
            .filter(|r| r.line().starts_with("POST "))
            .map(|r| r.body.clone())
            .collect()
    }

    pub fn client_messages(&self) -> Vec<String> {
        self.seen.from_client.lock().unwrap().clone()
    }

    pub fn pongs(&self) -> usize {
        self.seen.pongs.load(Ordering::SeqCst)
    }

    pub fn closes(&self) -> usize {
        self.seen.closes.load(Ordering::SeqCst)
    }

    /// The WebSocket connections that came to this path.
    pub fn connections(&self, path: &str) -> usize {
        count(&self.seen.connections, path)
    }

    /// The WebSocket connections to this path that are over.
    pub fn ended(&self, path: &str) -> usize {
        count(&self.seen.ended, path)
    }
}

fn count(counts: &Mutex<HashMap<String, usize>>, path: &str) -> usize {
    counts.lock().unwrap().get(path).copied().unwrap_or(0)
}

impl Drop for Sim {
    fn drop(&mut self) {
        self.seen.stop.store(true, Ordering::SeqCst);
    }
}

/// An answer of status 200 with its length.
pub fn ok(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn serve(mut stream: TcpStream, seen: &Seen, http: &Http, ws: &Ws) {
    // On macOS an accepted socket is non-blocking if its listener is.
    stream.set_nonblocking(false).unwrap();
    // A client can go at any moment: nothing here is a failure of a test.
    if stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .is_err()
    {
        return;
    }
    // Looked at without taking it, so that tungstenite can still read it.
    let started = Instant::now();
    let mut buffer = [0; 4096];
    let head = loop {
        let Ok(length) = stream.peek(&mut buffer) else {
            return;
        };
        if let Some(end) = buffer[..length].windows(4).position(|w| w == b"\r\n\r\n") {
            break String::from_utf8_lossy(&buffer[..end + 4]).into_owned();
        }
        if length == 0 || started.elapsed() > Duration::from_secs(5) {
            return;
        }
        thread::sleep(Duration::from_millis(2));
    };
    let request = Request {
        head,
        body: String::new(),
    };

    if request
        .head
        .to_ascii_lowercase()
        .contains("upgrade: websocket")
    {
        let path = request.path().to_owned();
        seen.requests.lock().unwrap().push(request);
        let number = {
            let mut connections = seen.connections.lock().unwrap();
            let count = connections.entry(path.clone()).or_default();
            *count += 1;
            *count - 1
        };
        if let Ok(socket) = tungstenite::accept(stream) {
            play(socket, ws(&path, number), seen);
            *seen.ended.lock().unwrap().entry(path).or_default() += 1;
        }
        return;
    }

    let mut head = vec![0; request.head.len()];
    if stream.read_exact(&mut head).is_err() {
        return;
    }
    let length = request
        .head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| value.trim().parse().unwrap());
    let mut body = vec![0; length];
    if stream.read_exact(&mut body).is_err() {
        return;
    }
    let request = Request {
        body: String::from_utf8(body).unwrap(),
        ..request
    };
    seen.requests.lock().unwrap().push(request.clone());
    match http(&request) {
        Answer::Close(bytes) => {
            let _ = stream.write_all(&bytes);
        }
        Answer::Keep(bytes) => {
            let _ = stream.write_all(&bytes);
            while !seen.stop.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn play(mut socket: WebSocket<TcpStream>, script: Script, seen: &Seen) {
    for message in script.send {
        if socket.send(message).is_err() {
            return;
        }
    }
    match script.then {
        Then::Close => {
            let _ = socket.close(None);
        }
        Then::Mute => {}
        _ => {
            if socket.send(Message::Ping("are you there".into())).is_err() {
                return;
            }
        }
    }
    // The message that is still to come, when, and how often after that.
    let (mut later, every) = match script.then {
        Then::Once(after, message) => (Some((Instant::now() + after, message)), None),
        Then::Repeat(every, message) => (Some((Instant::now() + every, message)), Some(every)),
        _ => (None, None),
    };
    if socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(50)))
        .is_err()
    {
        return;
    }
    while !seen.stop.load(Ordering::SeqCst) {
        if let Some((due, message)) = later.take() {
            if Instant::now() < due {
                later = Some((due, message));
            } else {
                if socket.send(message.clone()).is_err() {
                    return;
                }
                later = every.map(|every| (Instant::now() + every, message));
            }
        }
        match socket.read() {
            Ok(Message::Pong(data)) => {
                assert_eq!(&data[..], b"are you there");
                seen.pongs.fetch_add(1, Ordering::SeqCst);
            }
            Ok(Message::Close(_)) => {
                seen.closes.fetch_add(1, Ordering::SeqCst);
            }
            Ok(other) => seen.from_client.lock().unwrap().push(format!("{other:?}")),
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
    }
}

/// A Sentry as the third party's notes have it: only the IDs 0x25 and 0x26
/// until it is switched, and then the heartbeat too.
pub struct Sentry {
    pub sim: Sim,
    pub compatible: Arc<AtomicBool>,
}

impl Sentry {
    /// `switches` is false for one that answers the POST with an error.
    pub fn start(compatible: bool, switches: bool) -> Sentry {
        let compatible = Arc::new(AtomicBool::new(compatible));
        let mode = Arc::clone(&compatible);
        let sim = Sim::start(
            move |request| {
                if request.line().starts_with("POST ") {
                    if !switches {
                        let no = b"HTTP/1.1 500 No\r\nContent-Length: 0\r\n\r\n";
                        return Answer::Close(no.to_vec());
                    }
                    mode.store(request.body.contains("true"), Ordering::SeqCst);
                }
                Answer::Close(ok("{}"))
            },
            |path, _| Script::stay(vec![Message::text(format!("on {path}"))]),
        );
        Sentry { sim, compatible }
    }

    /// Sends its UDP stream with `send` until the result is dropped.
    pub fn stream(&self, send: impl Fn(&[u8]) + Send + 'static) -> UdpStream {
        let compatible = Arc::clone(&self.compatible);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            let mut turn = 0u32;
            while !stopped.load(Ordering::SeqCst) {
                send(&encode_frame(&[0x25, 1, 2]));
                send(&encode_frame(&[0x26, 3]));
                if turn.is_multiple_of(4) && compatible.load(Ordering::SeqCst) {
                    send(&encode_frame(&[0x00, 0x81]));
                }
                turn += 1;
                thread::sleep(Duration::from_millis(50));
            }
        });
        UdpStream {
            stop,
            thread: Some(thread),
        }
    }
}

/// A stream of datagrams that runs until this is dropped.
pub struct UdpStream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for UdpStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The usual config of a test: everything on 127.0.0.1, a UDP port that the
/// system chooses, and a time limit that no healthy test reaches.
pub fn config(profile: Profile, folder: &Folder, http_port: u16) -> Config {
    let mut config = Config::new(profile);
    config.host = Some(Ipv4Addr::LOCALHOST.into());
    config.http_port = http_port;
    config.udp_port = 0;
    // Not 0.0.0.0, which could make the firewall ask the owner of the screen.
    config.bind = Ipv4Addr::LOCALHOST.into();
    config.out = Some(folder.file());
    config.time_limit = Some(Duration::from_secs(60));
    config.status = StatusMode::Quiet;
    config
}

/// A recording that runs on its own thread.
pub struct Running {
    pub udp_port: u16,
    udp: Arc<UdpSocket>,
    stop: StopFlag,
    thread: JoinHandle<io::Result<Summary>>,
    path: PathBuf,
}

/// Opens the port and starts to record. UDP can be sent at once.
pub fn start(config: Config) -> Running {
    let path = config.out.clone().unwrap();
    let recorder = Recorder::bind(config).unwrap();
    let udp_port = recorder.udp_port();
    let stop = StopFlag::new();
    let outside = stop.clone();
    let thread = thread::spawn(move || recorder.record(Some(outside)));
    let udp = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap());
    Running {
        udp_port,
        udp,
        stop,
        thread,
        path,
    }
}

impl Running {
    /// The label of the UDP source.
    pub fn udp_src(&self) -> String {
        format!("udp:{}", self.udp_port)
    }

    /// The address that the recorder sees the datagrams come from.
    pub fn udp_peer(&self) -> String {
        self.udp.local_addr().unwrap().to_string()
    }

    pub fn udp_sender(&self) -> impl Fn(&[u8]) + Send + use<> {
        let (udp, port) = (Arc::clone(&self.udp), self.udp_port);
        move |datagram: &[u8]| {
            udp.send_to(datagram, (Ipv4Addr::LOCALHOST, port)).unwrap();
        }
    }

    pub fn send_udp(&self, datagram: &[u8]) {
        self.udp_sender()(datagram);
    }

    /// Waits until what is in the file so far is as wanted.
    pub fn wait_for(&self, what: &str, wanted: impl Fn(&[Event], &[Note]) -> bool) {
        let started = Instant::now();
        loop {
            let (events, notes) = so_far(&self.path);
            if wanted(&events, &notes) {
                return;
            }
            assert!(
                started.elapsed() < PATIENCE && !self.thread.is_finished(),
                "waited for {what} in vain. Events: {events:#?} Notes: {notes:#?}"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Stops the recording as Ctrl-C does, and reads its file.
    pub fn stop(self) -> Recording {
        self.stop.stop();
        self.end()
    }

    /// Waits for the recording to end by itself, and reads its file.
    pub fn end(self) -> Recording {
        let started = Instant::now();
        while !self.thread.is_finished() {
            assert!(started.elapsed() < PATIENCE, "the recording does not end");
            thread::sleep(Duration::from_millis(10));
        }
        let summary = self.thread.join().unwrap().unwrap();
        read(&self.path, summary)
    }
}

/// What a finished file holds.
#[derive(Debug)]
pub struct Recording {
    pub header: Header,
    pub events: Vec<Event>,
    pub notes: Vec<Note>,
    pub footer: Footer,
}

impl Recording {
    /// The events of one source, in their order.
    pub fn of(&self, src: &str) -> Vec<&Event> {
        self.events.iter().filter(|e| e.src == src).collect()
    }

    /// The payloads that came in on one source.
    pub fn received(&self, src: &str) -> Vec<&[u8]> {
        self.of(src)
            .into_iter()
            .filter(|e| e.dir == Direction::In)
            .map(|e| e.payload.as_bytes())
            .collect()
    }

    /// The notes of one source that hold this text.
    pub fn notes_with(&self, src: &str, text: &str) -> Vec<&Note> {
        self.notes
            .iter()
            .filter(|n| n.src.as_deref() == Some(src) && n.note.contains(text))
            .collect()
    }
}

/// The events and notes of the lines that are on the disk already.
pub fn so_far(path: &Path) -> (Vec<Event>, Vec<Note>) {
    let (mut events, mut notes) = (Vec::new(), Vec::new());
    let Ok(file) = File::open(path) else {
        return (events, notes);
    };
    let Ok(reader) = RecordingReader::new(BufReader::new(file)) else {
        return (events, notes);
    };
    // The last line can be half written: it is left for the next look.
    for record in reader.map_while(Result::ok) {
        match record {
            Record::Event(event) => events.push(event),
            Record::Note(note) => notes.push(note),
            _ => {}
        }
    }
    (events, notes)
}

/// Reads a file that must have ended cleanly, with no bad line, and checks it
/// against the summary.
fn read(path: &Path, summary: Summary) -> Recording {
    let recording = read_file(path);
    assert_eq!(summary.events, recording.footer.events);
    assert_eq!(summary.bytes, recording.footer.bytes);
    assert_eq!(summary.path, path);
    recording
}

/// Reads a file that must have ended cleanly, with no bad line.
pub fn read_file(path: &Path) -> Recording {
    let mut reader = RecordingReader::new(BufReader::new(File::open(path).unwrap())).unwrap();
    let header = reader.header().clone();
    let (mut events, mut notes, mut footer) = (Vec::new(), Vec::new(), None);
    for record in reader.by_ref() {
        match record.unwrap() {
            Record::Event(event) => events.push(event),
            Record::Note(note) => notes.push(note),
            Record::Footer(last) => footer = Some(last),
            Record::Header(_) => panic!("a second header"),
        }
    }
    assert!(reader.ended_cleanly());
    let footer = footer.unwrap();
    assert_eq!(footer.events, events.len() as u64);
    Recording {
        header,
        events,
        notes,
        footer,
    }
}
