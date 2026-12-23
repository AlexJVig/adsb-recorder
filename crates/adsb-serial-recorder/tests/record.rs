//! Whole recordings from a pseudo-terminal, which stands for the serial port.
#![cfg(unix)]

use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use adsb_recorder_core::gdl90;
use adsb_recorder_core::reader::RecordingReader;
use adsb_recorder_core::record::{Direction, Event, Footer, Header, Level, Note, Payload, Record};
use adsb_recorder_core::session::{StatusMode, StopFlag, Summary};
use adsb_serial_recorder::{Config, record};
use serialport::{SerialPort, TTYPort};

/// A pseudo-terminal on macOS takes no speed. On Linux it takes any.
const PTY_BAUD: u32 = if cfg!(target_os = "macos") { 0 } else { 38_400 };

/// The longest wait for anything. A test that works never comes near it.
const LIMIT: Duration = Duration::from_secs(20);

/// A folder of its own, removed at the end of the test.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "adsbrec-serial-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The far end of the port: what a test writes to it, the recorder reads.
struct Pty {
    master: TTYPort,
    /// Kept open, as the recorder opens the port a second time by its path.
    _slave: TTYPort,
    path: String,
}

impl Pty {
    fn new() -> Pty {
        // `pair` asks for the name with a call that two threads cannot use at
        // one time.
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let (master, slave) = TTYPort::pair().unwrap();
        let path = slave.name().unwrap();
        Pty {
            master,
            _slave: slave,
            path,
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).unwrap();
    }
}

fn config(device: &str, out: &Path) -> Config {
    let mut config = Config::new(device, out);
    config.baud = PTY_BAUD;
    config.status = StatusMode::Quiet;
    config
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < LIMIT, "no sign of {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The records of a file, also while it is being written.
fn records(path: &Path) -> Vec<Record> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    match RecordingReader::new(BufReader::new(file)) {
        Ok(reader) => reader.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

fn payloads(events: &[Event]) -> Vec<u8> {
    events
        .iter()
        .flat_map(|event| event.payload.as_bytes().to_vec())
        .collect()
}

fn events(records: &[Record]) -> Vec<Event> {
    records
        .iter()
        .filter_map(|record| match record {
            Record::Event(event) => Some(event.clone()),
            _ => None,
        })
        .collect()
}

fn notes(records: &[Record]) -> Vec<Note> {
    records
        .iter()
        .filter_map(|record| match record {
            Record::Note(note) => Some(note.clone()),
            _ => None,
        })
        .collect()
}

/// A recording that runs on its own thread.
struct Running {
    out: PathBuf,
    stop: StopFlag,
    thread: Option<JoinHandle<std::io::Result<Summary>>>,
}

impl Running {
    /// Starts a recording and waits until its port is open: the file is made
    /// after that.
    fn start(config: Config) -> Running {
        let out = config.out_path.clone();
        let stop = StopFlag::new();
        let flag = stop.clone();
        let thread = thread::spawn(move || record(&config, Some(&flag)));
        let running = Running {
            out,
            stop,
            thread: Some(thread),
        };
        wait_until("the file", || running.out.exists());
        running
    }

    /// Waits until the file holds these bytes and no others.
    fn wait_for_bytes(&self, expected: &[u8]) {
        wait_until("the bytes in the file", || {
            let got = payloads(&events(&records(&self.out)));
            assert!(expected.starts_with(&got), "other bytes than sent: {got:?}");
            got.len() == expected.len()
        });
    }

    fn wait_for_note(&self, level: Level, part: &str) {
        wait_until(part, || {
            notes(&records(&self.out))
                .iter()
                .any(|note| note.level == level && note.note.contains(part))
        });
    }

    fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Waits for the end, which must be clean.
    fn end(mut self) -> Ended {
        wait_until("the end", || !self.is_running());
        let summary = self.thread.take().unwrap().join().unwrap().unwrap();
        let file = BufReader::new(File::open(&self.out).unwrap());
        let mut reader = RecordingReader::new(file).unwrap();
        let header = reader.header().clone();
        let all: Vec<Record> = reader.by_ref().map(Result::unwrap).collect();
        assert!(reader.ended_cleanly());
        let Some(Record::Footer(footer)) = all.last() else {
            panic!("no footer");
        };
        Ended {
            summary,
            header,
            events: events(&all),
            notes: notes(&all),
            footer: footer.clone(),
        }
    }

    fn stop(self) -> Ended {
        self.stop.stop();
        self.end()
    }
}

impl Drop for Running {
    /// So that a failed test does not leave a recording behind.
    fn drop(&mut self) {
        self.stop.stop();
    }
}

struct Ended {
    summary: Summary,
    header: Header,
    events: Vec<Event>,
    notes: Vec<Note>,
    footer: Footer,
}

#[test]
fn gdl90_frames_are_stored_byte_for_byte() {
    // All 256 values, so also those that a terminal would act on if it were not
    // raw: Ctrl-C, Ctrl-D, XON, XOFF, CR and LF.
    let all: Vec<u8> = [0x14].into_iter().chain(0..=255).collect();
    let heartbeat = gdl90::encode_frame(&[0x00, 0x81, 0x41, 0xdb, 0xd0, 0x08, 0x02]);
    let report = gdl90::encode_frame(&all);
    let sent: Vec<u8> = [&heartbeat[..], &report, &heartbeat, &report, &heartbeat].concat();

    let folder = Folder::new();
    let mut pty = Pty::new();
    let running = Running::start(config(&pty.path, &folder.file("a.jsonl")));
    // The first piece ends inside the first frame and is read alone.
    let (first, rest) = sent.split_at(5);
    pty.send(first);
    running.wait_for_bytes(first);
    for piece in rest.chunks(37) {
        pty.send(piece);
        thread::sleep(Duration::from_millis(5));
    }
    running.wait_for_bytes(&sent);
    // Nothing comes back: the recorder sends no byte to the device.
    pty.master.set_timeout(Duration::from_millis(200)).unwrap();
    let back = pty.master.read(&mut [0; 16]);
    assert_eq!(back.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    let ended = running.stop();

    let label = format!("serial:{}", pty.path);
    assert_eq!(payloads(&ended.events), sent);
    assert!(ended.events.len() >= 2);
    assert_eq!(ended.events[0].payload, Payload::Bytes(first.to_vec()));
    for event in &ended.events {
        assert_eq!(event.src, label);
        assert_eq!(event.dir, Direction::In);
        assert_eq!(event.peer, None);
        assert!(matches!(event.payload, Payload::Bytes(_)), "{event:?}");
    }
    assert_eq!(ended.header.profile, "serial");
    assert_eq!(ended.header.tool, "adsb-serial-recorder 0.1.0");
    assert_eq!(ended.header.sources, std::slice::from_ref(&label));
    assert_eq!(ended.header.meta["framing"], "8N1");
    assert_eq!(ended.footer.reason, "stopped by the user");
    assert_eq!(ended.summary.events, ended.events.len() as u64);
    assert_eq!(ended.summary.bytes, sent.len() as u64);
    assert_eq!(ended.summary.sources.len(), 1);
    assert_eq!(ended.summary.sources[0].src, label);
}

#[test]
fn text_is_stored_as_text_and_other_bytes_as_hex() {
    let folder = Folder::new();
    let mut pty = Pty::new();
    let mut config = config(&pty.path, &folder.file("a.jsonl"));
    config.text = true;
    let running = Running::start(config);
    let mut sent = Vec::new();
    for line in ["$GPTXT,Zürich 47° é*00\r\n", "$GPGGA,1,2,3*00\r\n"] {
        pty.send(line.as_bytes());
        sent.extend_from_slice(line.as_bytes());
        running.wait_for_bytes(&sent);
    }
    let text_length = sent.len();
    let not_text = [0xff, 0xfe, 0x00, 0xc3];
    pty.send(&not_text);
    sent.extend_from_slice(&not_text);
    running.wait_for_bytes(&sent);
    let ended = running.stop();

    assert_eq!(payloads(&ended.events), sent);
    let (last, text) = ended.events.split_last().unwrap();
    assert_eq!(last.payload, Payload::Bytes(not_text.to_vec()));
    assert_eq!(payloads(text).len(), text_length);
    for event in text {
        assert!(matches!(event.payload, Payload::Text(_)), "{event:?}");
    }
}

#[test]
fn a_port_that_goes_away_does_not_end_the_recording() {
    let folder = Folder::new();
    let mut pty = Pty::new();
    // A link to the port: once the pty is gone, the system can give its name to
    // the pty of another test.
    let link = folder.file("port");
    symlink(&pty.path, &link).unwrap();
    let running = Running::start(config(link.to_str().unwrap(), &folder.file("a.jsonl")));
    pty.send(b"before");
    running.wait_for_bytes(b"before");

    fs::remove_file(&link).unwrap();
    drop(pty);
    running.wait_for_note(Level::Warn, "the port failed");
    assert!(running.is_running());
    let asked = Instant::now();
    let ended = running.stop();

    // Also in the middle of the wait for the next try.
    assert!(asked.elapsed() < Duration::from_secs(10));
    assert_eq!(payloads(&ended.events), b"before");
    assert_eq!(ended.footer.reason, "stopped by the user");
}

#[test]
fn a_port_that_comes_back_is_read_again() {
    let folder = Folder::new();
    let mut pty = Pty::new();
    // The link stands for a name that stays when a cable is plugged in again,
    // such as those in /dev/serial/by-id on Linux.
    let link = folder.file("port");
    symlink(&pty.path, &link).unwrap();
    let running = Running::start(config(link.to_str().unwrap(), &folder.file("a.jsonl")));
    pty.send(b"before");
    running.wait_for_bytes(b"before");

    fs::remove_file(&link).unwrap();
    drop(pty);
    running.wait_for_note(Level::Warn, "the port failed");
    // Longer than the time to the next try, so that one try fails.
    thread::sleep(Duration::from_millis(2500));
    let mut back = Pty::new();
    symlink(&back.path, &link).unwrap();
    running.wait_for_note(Level::Info, "the port is open again");
    back.send(b" and after");
    running.wait_for_bytes(b"before and after");
    let ended = running.stop();

    let failed = ended.notes.iter().filter(|n| n.note.contains("failed"));
    assert_eq!(failed.count(), 1);
    assert_eq!(payloads(&ended.events), b"before and after");
}

#[test]
fn the_time_limit_ends_the_recording() {
    let folder = Folder::new();
    let pty = Pty::new();
    let mut config = config(&pty.path, &folder.file("a.jsonl"));
    config.max_duration = Some(Duration::from_millis(500));
    let ended = Running::start(config).end();
    assert_eq!(ended.footer.reason, "time limit reached");
    assert!(ended.footer.t >= 500_000_000);
}

#[test]
fn a_port_that_does_not_exist_leaves_no_file() {
    let folder = Folder::new();
    let device = folder.file("no-such-port");
    let device = device.to_str().unwrap();
    let out = folder.file("a.jsonl");
    let error = record(&config(device, &out), None).unwrap_err().to_string();
    assert!(error.contains(device), "{error}");
    assert!(error.contains("No such file"), "{error}");
    assert!(error.contains("--list"), "{error}");
    assert!(!out.exists());
}

#[test]
fn a_file_that_exists_is_not_written_over() {
    let folder = Folder::new();
    let pty = Pty::new();
    let out = folder.file("a.jsonl");
    fs::write(&out, "kept").unwrap();
    let error = record(&config(&pty.path, &out), None).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(&out).unwrap(), "kept");
}
