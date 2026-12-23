//! A real session on a real file.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use adsb_recorder_core::gdl90;
use adsb_recorder_core::reader::RecordingReader;
use adsb_recorder_core::record::{Direction, Event, Footer, Header, Level, Note, Payload, Record};
use adsb_recorder_core::session::{RunEnd, Session, SessionConfig, StatusMode};

/// A folder of its own, removed at the end of the test.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!(
            "adsbrec-core-{}-{}-{nanos}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn file(&self) -> PathBuf {
        self.0.join("recording.jsonl")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// xorshift64: enough for test data, and the same on every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn bytes(&mut self, length: usize) -> Vec<u8> {
        (0..length).map(|_| (self.next() >> 24) as u8).collect()
    }
}

fn config(path: &Path) -> SessionConfig {
    let mut config = SessionConfig::new(path, "test 1.2.3", "generic");
    config.status = StatusMode::Quiet;
    config
}

struct Recording {
    header: Header,
    events: Vec<Event>,
    notes: Vec<Note>,
    footer: Footer,
}

/// Reads a file that must have ended cleanly, with no bad line.
fn read(path: &Path) -> Recording {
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
    assert_eq!(reader.skipped(), 0);
    Recording {
        header,
        events,
        notes,
        footer: footer.unwrap(),
    }
}

/// Payloads of every kind that could be damaged on the way into the file.
fn payloads(seed: u64) -> Vec<Payload> {
    let mut random = Random(seed);
    let mut payloads = vec![
        Payload::Bytes((0..=255).collect()),
        Payload::Bytes(Vec::new()),
        Payload::Text(String::new()),
        Payload::Bytes(random.bytes(200_000)),
        Payload::Text("quote \" backslash \\ newline \n return \r\n tab \t".to_owned()),
        Payload::Text("é ü 漢 🛩 \u{0} \u{1f} \u{7f} \u{2028} \u{feff}".to_owned()),
        Payload::Text("a long line, \"quoted\" \\ and more\n".repeat(3000)),
    ];
    for index in 0..200 {
        let length = (random.next() % 600) as usize;
        let bytes = random.bytes(length);
        payloads.push(match index % 4 {
            0 => Payload::Text(String::from_utf8_lossy(&bytes).into_owned()),
            _ => Payload::Bytes(bytes),
        });
    }
    payloads
}

#[test]
fn every_byte_from_several_threads_comes_back() {
    let folder = Folder::new();
    let path = folder.file();
    let labels = ["udp:1", "ws:/a", "serial:x", "ble:a/b"];
    let mut cfg = config(&path);
    cfg.sources = labels.iter().map(|&s| s.to_owned()).collect();
    cfg.sources.push("http:GET /x".to_owned());
    cfg.gdl90_sources = vec!["udp:1".to_owned()];
    cfg.meta = BTreeMap::from([("host".to_owned(), "127.0.0.1 \"é\"".to_owned())]);
    let planned = cfg.sources.clone();
    let meta = cfg.meta.clone();
    let before_ms = adsb_recorder_core::clock::unix_ms_now();

    let (mut session, sink, stop) = Session::create(cfg).unwrap();
    let stats = session.stats();

    let threads: Vec<_> = labels
        .iter()
        .enumerate()
        .map(|(number, &label)| {
            let sink = sink.clone();
            thread::spawn(move || {
                let sent = payloads(number as u64 + 1);
                for payload in &sent {
                    sink.event(
                        label,
                        Direction::In,
                        Some("peer:1".to_owned()),
                        payload.clone(),
                    );
                }
                sink.note(Level::Info, Some(label), "done");
                sent
            })
        })
        .collect();
    let stopper = thread::spawn(move || {
        let sent: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        stop.stop();
        sent
    });

    session.run().unwrap();
    assert_eq!(session.ended_by(), Some(RunEnd::StopFlag));
    let sent = stopper.join().unwrap();

    // What a link crate does after `run`: it adds its last records.
    let request = Payload::Text("POST /x HTTP/1.1\r\n\r\n".to_owned());
    sink.event("http:GET /x", Direction::Out, None, request.clone());
    sink.alert(None, "the last word");
    let summary = session.finish("test over").unwrap();
    // The session is gone: nothing happens, and nothing breaks.
    sink.event("udp:1", Direction::In, None, Payload::Bytes(vec![1]));
    sink.note(Level::Warn, None, "late");
    sink.alert(None, "late");

    let recording = read(&path);
    let header = &recording.header;
    assert_eq!(header.tool, "test 1.2.3");
    assert_eq!(header.profile, "generic");
    assert_eq!(header.os, std::env::consts::OS);
    assert_eq!(header.sources, planned);
    assert_eq!(header.meta, meta);
    assert!(header.started_unix_ms >= before_ms);
    assert_eq!(
        header.started_utc,
        adsb_recorder_core::clock::rfc3339_utc(header.started_unix_ms)
    );

    let mut total_events = 1;
    let mut total_bytes = request.len() as u64;
    for (number, &label) in labels.iter().enumerate() {
        let events: Vec<_> = recording.events.iter().filter(|e| e.src == label).collect();
        assert_eq!(events.len(), sent[number].len(), "{label}");
        for (index, (event, payload)) in events.iter().zip(&sent[number]).enumerate() {
            assert!(event.payload == *payload, "{label} payload {index}");
            assert_eq!(event.dir, Direction::In);
            assert_eq!(event.peer.as_deref(), Some("peer:1"));
        }
        assert!(events.windows(2).all(|pair| pair[0].t <= pair[1].t));
        total_events += events.len() as u64;
        total_bytes += sent[number]
            .iter()
            .map(|payload| payload.len() as u64)
            .sum::<u64>();
    }
    let last = recording.events.last().unwrap();
    assert_eq!(last.payload, request);
    assert_eq!(last.dir, Direction::Out);
    assert_eq!(recording.events.len() as u64, total_events);
    assert_eq!(recording.notes.len(), labels.len() + 1);
    let word = recording.notes.last().unwrap();
    assert_eq!(
        (word.level, word.note.as_str()),
        (Level::Warn, "the last word")
    );

    let footer = &recording.footer;
    assert_eq!(footer.reason, "test over");
    assert_eq!(footer.events, total_events);
    assert_eq!(footer.bytes, total_bytes);
    assert!(footer.t >= last.t);

    assert_eq!(summary.path, path);
    assert_eq!(summary.events, total_events);
    assert_eq!(summary.bytes, total_bytes);
    assert_eq!(summary.duration, Duration::from_nanos(footer.t));
    assert_eq!(summary.file_size, fs::metadata(&path).unwrap().len());
    let counted: Vec<_> = summary.sources.iter().map(|s| s.src.clone()).collect();
    assert_eq!(counted, planned);
    assert_eq!(
        summary.sources.iter().map(|s| s.events).sum::<u64>(),
        total_events
    );
    assert_eq!(
        stats.snapshot().source("udp:1").unwrap().events,
        sent[0].len() as u64
    );
}

#[test]
fn create_never_writes_over_a_file() {
    let folder = Folder::new();
    let path = folder.file();
    fs::write(&path, "keep me").unwrap();
    let error = Session::create(config(&path)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert!(error.to_string().contains("recording.jsonl"), "{error}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "keep me");

    let other = folder.0.join("other.jsonl");
    let first = Session::create(config(&other)).unwrap();
    let second = Session::create(config(&other)).unwrap_err();
    assert_eq!(second.kind(), io::ErrorKind::AlreadyExists);
    drop(first);
}

#[test]
fn the_time_limit_ends_run() {
    let folder = Folder::new();
    let path = folder.file();
    let mut cfg = config(&path);
    cfg.max_duration = Some(Duration::from_millis(200));
    let started = Instant::now();
    let (mut session, sink, stop) = Session::create(cfg).unwrap();
    session.run().unwrap();
    assert!(started.elapsed() >= Duration::from_millis(200));
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(session.ended_by(), Some(RunEnd::TimeLimit));
    assert!(stop.is_stopped(), "the sources must be told to end");
    let reason = session.ended_by().unwrap().reason();
    session.finish(reason).unwrap();
    drop(sink);
    let recording = read(&path);
    assert_eq!(recording.footer.reason, "time limit reached");
    assert!(recording.footer.t >= 200_000_000);
    assert!(recording.events.is_empty());
}

#[test]
fn dropping_every_sink_ends_run() {
    let folder = Folder::new();
    let path = folder.file();
    let (mut session, sink, _stop) = Session::create(config(&path)).unwrap();
    let thread = thread::spawn(move || {
        let second = sink.clone();
        sink.event("udp:1", Direction::In, None, Payload::Bytes(vec![1]));
        drop(sink);
        thread::sleep(Duration::from_millis(100));
        second.event("udp:1", Direction::In, None, Payload::Bytes(vec![2]));
    });
    session.run().unwrap();
    assert_eq!(session.ended_by(), Some(RunEnd::NoSink));
    thread.join().unwrap();
    let started = Instant::now();
    let summary = session.finish("ended").unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(summary.events, 2);
    assert_eq!(read(&path).events.len(), 2);
}

#[test]
fn a_stop_is_told_as_a_stop_even_when_the_sources_end_first() {
    let folder = Folder::new();
    let (mut session, sink, stop) = Session::create(config(&folder.file())).unwrap();
    let thread = thread::spawn(move || {
        // `run` is waiting for records by now. A source that sees the flag
        // drops its sink before `run` looks at the flag again.
        thread::sleep(Duration::from_millis(100));
        stop.stop();
        drop(sink);
    });
    session.run().unwrap();
    thread.join().unwrap();
    assert_eq!(session.ended_by(), Some(RunEnd::StopFlag));
}

#[test]
fn a_silence_and_its_end_are_written_into_the_file() {
    let folder = Folder::new();
    let path = folder.file();
    let mut cfg = config(&path);
    cfg.sources = vec!["udp:1".to_owned(), "ws:/never".to_owned()];
    cfg.silence_alarm = Duration::from_millis(100);
    let (mut session, sink, _stop) = Session::create(cfg).unwrap();
    let thread = thread::spawn(move || {
        let frame = gdl90::encode_frame(&[gdl90::HEARTBEAT_ID, 1]);
        sink.event("udp:1", Direction::In, None, Payload::Bytes(frame.clone()));
        sink.event("http:GET /x", Direction::In, None, Payload::Bytes(vec![1]));
        thread::sleep(Duration::from_millis(400));
        sink.event("udp:1", Direction::In, None, Payload::Bytes(frame));
    });
    session.run().unwrap();
    thread.join().unwrap();
    session.finish("ended").unwrap();

    let notes = read(&path).notes;
    let short: Vec<_> = notes
        .iter()
        .map(|n| (n.level, n.src.as_deref().unwrap(), n.note.as_str()))
        .collect();
    // One alarm only, and none for the request or the source that never spoke.
    assert_eq!(
        short,
        [
            (Level::Warn, "udp:1", "no data for 0 s"),
            (Level::Info, "udp:1", "data is back after 0 s"),
        ]
    );
}

#[test]
fn a_short_name_for_the_screen_never_goes_into_the_file() {
    let folder = Folder::new();
    let path = folder.file();
    let label = "ble:0000180d-0000-1000-8000-00805f9b34fb/00002a37-0000-1000-8000-00805f9b34fb";
    let mut cfg = config(&path);
    cfg.sources = vec![label.to_owned()];
    cfg.status_names = BTreeMap::from([(label.to_owned(), "short-name".to_owned())]);
    cfg.silence_alarm = Duration::from_millis(100);
    let (mut session, sink, _stop) = Session::create(cfg).unwrap();
    let thread = thread::spawn(move || {
        sink.event(label, Direction::In, None, Payload::Bytes(vec![1]));
        thread::sleep(Duration::from_millis(400));
        sink.event(label, Direction::In, None, Payload::Bytes(vec![2]));
        sink.note(Level::Info, Some(label), "a note");
        sink.alert(Some(label), "an alert");
    });
    session.run().unwrap();
    thread.join().unwrap();
    let summary = session.finish("ended").unwrap();

    assert_eq!(summary.sources[0].src, label);
    assert!(!fs::read_to_string(&path).unwrap().contains("short-name"));
    let recording = read(&path);
    assert_eq!(recording.header.sources, [label]);
    assert_eq!(recording.events.len(), 2);
    assert!(recording.events.iter().all(|event| event.src == label));
    // The two alarm notes, the note and the alert.
    assert_eq!(recording.notes.len(), 4);
    assert!(
        recording
            .notes
            .iter()
            .all(|n| n.src.as_deref() == Some(label))
    );
}

#[test]
fn a_running_session_puts_each_event_on_the_disk_and_counts_it() {
    let folder = Folder::new();
    let path = folder.file();
    let mut cfg = config(&path);
    cfg.gdl90_sources = vec!["udp:1".to_owned()];
    let (mut session, sink, stop) = Session::create(cfg).unwrap();
    let stats = session.stats();
    let watched = path.clone();
    let watcher = thread::spawn(move || {
        let frame = gdl90::encode_frame(&[gdl90::HEARTBEAT_ID, 1]);
        sink.event("udp:1", Direction::In, None, Payload::Bytes(frame));
        let started = Instant::now();
        let mut on_disk = false;
        let mut counted = false;
        while !(on_disk && counted) && started.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(20));
            on_disk = fs::read_to_string(&watched)
                .unwrap()
                .contains("\"type\":\"event\"");
            counted = stats
                .gdl90_ids_within("udp:1", Duration::from_secs(60))
                .contains(&gdl90::HEARTBEAT_ID);
        }
        stop.stop();
        (on_disk, counted)
    });
    session.run().unwrap();
    assert_eq!(watcher.join().unwrap(), (true, true));
}
