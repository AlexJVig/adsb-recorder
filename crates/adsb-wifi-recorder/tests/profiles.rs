//! A whole recording of each profile, against a simulated receiver.

mod common;

use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use adsb_recorder_core::gdl90::encode_frame;
use adsb_recorder_core::record::{Direction, Event, Level, Payload};
use adsb_wifi_recorder::Profile;
use common::{Answer, Folder, Script, Sentry, Sim, config, ok, start};
use tungstenite::Message;

/// Bytes that could be damaged on the way into the file.
fn every_byte() -> Vec<u8> {
    (0..=255).collect()
}

/// An answer of the simulated Stratux, in one of the ways that a server can
/// end one.
fn stratux_answer(path: &str) -> Vec<u8> {
    match path {
        // With a length, on a connection that stays open: see `Keep` below.
        "/getStatus" => ok("{\"Version\":\"v1\",\"é\":\"漢\"}"),
        "/getSituation" => b"HTTP/1.1 200 OK\r\n\r\nended by the close\r\n".to_vec(),
        "/getTowers" => {
            let mut answer = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n".to_vec();
            answer.extend([0xff, 0x00, 0x7e]);
            answer.extend(b"\r\n0\r\n\r\n");
            answer
        }
        _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
    }
}

fn traffic_messages() -> Vec<Message> {
    vec![
        Message::text("{\"Icao_addr\":10560325}"),
        Message::text("é ü 漢 \u{0} \" \\ \r\n".repeat(5000)),
        Message::binary(every_byte()),
    ]
}

fn status_messages() -> Vec<Message> {
    vec![Message::text("{\"Errors\":[]}"), Message::text("")]
}

#[test]
fn stratux_records_every_byte_and_only_asks() {
    let sim = Sim::start(
        |request| match request.path() {
            "/getStatus" => Answer::Keep(stratux_answer(request.path())),
            path => Answer::Close(stratux_answer(path)),
        },
        |path, _| match path {
            "/traffic" => Script::stay(traffic_messages()),
            "/status" => Script::stay(status_messages()),
            _ => Script::stay(Vec::new()),
        },
    );
    let folder = Folder::new();
    let running = start(config(Profile::Stratux, &folder, sim.port));
    let datagrams = [
        encode_frame(&[0x00, 0x81, 0x41, 0xdb, 0xd0, 0x08, 0x02]),
        every_byte(),
        Vec::new(),
        b"text that is still written as hex".to_vec(),
        (0..8000u32).map(|i| (i % 251) as u8).collect(),
    ];
    for datagram in &datagrams {
        running.send_udp(datagram);
    }
    let udp = running.udp_src();
    let peer = running.udp_peer();
    running.wait_for("everything", |events, _| {
        // 5 datagrams, 3 and 2 messages, 3 requests and their answers.
        events.len() == 5 + 3 + 2 + 6
    });
    running.wait_for("both pongs", |_, _| sim.pongs() == 2);
    let recording = running.stop();

    let header = &recording.header;
    assert_eq!(header.profile, "stratux");
    assert_eq!(
        header.tool,
        concat!("adsb-wifi-recorder ", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(
        header.sources,
        [
            udp.as_str(),
            "ws:/traffic",
            "ws:/status",
            "http:GET /getStatus",
            "http:GET /getSituation",
            "http:GET /getTowers",
        ]
    );
    assert_eq!(header.meta["host"], "127.0.0.1");
    assert_eq!(header.meta["http_port"], sim.port.to_string());

    let heard = recording.of(&udp);
    assert_eq!(heard.len(), datagrams.len());
    for (event, datagram) in heard.iter().zip(&datagrams) {
        assert_eq!(event.dir, Direction::In);
        assert_eq!(event.peer.as_deref(), Some(peer.as_str()));
        assert_eq!(event.payload, Payload::Bytes(datagram.clone()));
    }

    for (src, sent) in [
        ("ws:/traffic", traffic_messages()),
        ("ws:/status", status_messages()),
    ] {
        let got: Vec<Payload> = recording
            .of(src)
            .iter()
            .map(|e| e.payload.clone())
            .collect();
        let wanted: Vec<Payload> = sent
            .into_iter()
            .map(|message| match message {
                Message::Text(text) => Payload::Text(text.as_str().to_owned()),
                other => Payload::Bytes(other.into_data().to_vec()),
            })
            .collect();
        assert!(got == wanted, "{src}: {got:?}");
        assert!(recording.of(src).iter().all(|e| e.dir == Direction::In));
    }

    for path in ["/getStatus", "/getSituation", "/getTowers"] {
        let events = recording.of(&format!("http:GET {path}"));
        let [request, answer] = events[..] else {
            panic!("{path}: {events:?}");
        };
        let asked = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\
             Accept-Encoding: identity\r\n\r\n",
            sim.port
        );
        assert_eq!(request.dir, Direction::Out);
        assert_eq!(request.payload, Payload::Text(asked));
        assert_eq!(answer.dir, Direction::In);
        assert_eq!(
            answer.payload,
            Payload::text_or_bytes(stratux_answer(path)),
            "{path}"
        );
        assert!(request.t <= answer.t);
    }
    // The answer that is not UTF-8 is there as bytes.
    assert!(matches!(
        recording.of("http:GET /getTowers")[1].payload,
        Payload::Bytes(_)
    ));

    // All that the receiver got: these requests, and pongs to its pings.
    assert_eq!(
        sim.lines(),
        [
            "GET /getSituation HTTP/1.1",
            "GET /getStatus HTTP/1.1",
            "GET /getTowers HTTP/1.1",
            "GET /status HTTP/1.1",
            "GET /traffic HTTP/1.1",
        ]
    );
    assert_eq!(sim.client_messages(), Vec::<String>::new());
    let origin = format!("Origin: http://127.0.0.1:{}\r\n", sim.port);
    for request in sim.requests() {
        if request.path() == "/traffic" || request.path() == "/status" {
            assert!(request.head.contains(&origin), "{}", request.head);
        }
    }

    for path in ["/traffic", "/status"] {
        let src = format!("ws:{path}");
        let connected = recording.notes_with(&src, "connected to ws://");
        assert_eq!(connected.len(), 1);
        assert_eq!(connected[0].level, Level::Info);
        assert_eq!(recording.notes_with(&src, "disconnected: ").len(), 1);
    }
    // Nothing went wrong, and there is no hint: UDP came.
    let warnings: Vec<_> = recording
        .notes
        .iter()
        .filter(|n| n.level == Level::Warn && !n.note.starts_with("no data for"))
        .collect();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(recording.footer.reason, "stopped by the user");
}

#[test]
fn generic_records_udp_and_connects_to_nothing() {
    let sim = Sim::quiet();
    let folder = Folder::new();
    // A host and a port are given, and must not be used.
    let running = start(config(Profile::Generic, &folder, sim.port));
    let udp = running.udp_src();
    let datagrams = [encode_frame(&[0x14, 1]), every_byte(), vec![0x7e]];
    for datagram in &datagrams {
        running.send_udp(datagram);
    }
    running.wait_for("the datagrams", |events, _| events.len() == 3);
    // Time in which a connection would have come.
    thread::sleep(Duration::from_millis(500));
    let recording = running.stop();

    assert_eq!(recording.header.profile, "generic");
    assert_eq!(recording.header.sources, [udp.as_str()]);
    assert!(recording.header.meta.is_empty());
    assert_eq!(recording.received(&udp), datagrams);
    assert_eq!(recording.events.len(), 3);
    assert!(sim.requests().is_empty(), "{:?}", sim.requests());
}

#[test]
fn the_time_limit_ends_the_recording() {
    let folder = Folder::new();
    let mut cfg = config(Profile::Generic, &folder, 1);
    cfg.time_limit = Some(Duration::from_millis(500));
    let running = start(cfg);
    let recording = running.end();
    assert_eq!(recording.footer.reason, "time limit reached");
    assert!(recording.footer.t >= 500_000_000);
}

const SWITCH: &str = "http:POST /settings/?action=set";
const ON: &str = r#"{"publicGDL90": true}"#;
const OFF: &str = r#"{"publicGDL90": false}"#;

/// The wait before the switch, in the tests.
const WAIT: Duration = Duration::from_secs(1);

fn answers(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| e.src == SWITCH && e.dir == Direction::In)
        .count()
}

/// The GETs and the two WebSocket handshakes, sorted: all that a Sentry gets
/// but the switch.
const SENTRY_ASKED: [&str; 4] = [
    "GET / HTTP/1.1",
    "GET /?action=get HTTP/1.1",
    "GET /settings/?action=get HTTP/1.1",
    "GET /stats HTTP/1.1",
];

fn gets(sim: &Sim) -> Vec<String> {
    let mut lines = sim.lines();
    lines.retain(|line| !line.starts_with("POST "));
    lines
}

fn switch_request(port: u16, body: &str) -> Payload {
    Payload::Text(format!(
        "POST /settings/?action=set HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Connection: close\r\nAccept-Encoding: identity\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    ))
}

#[test]
fn sentry_turns_the_mode_on_once_and_off_at_the_end() {
    let sentry = Sentry::start(false, true);
    let folder = Folder::new();
    let mut cfg = config(Profile::Sentry, &folder, sentry.sim.port);
    cfg.sentry_wait = WAIT;
    let running = start(cfg);
    let udp = running.udp_src();
    let stream = sentry.stream(running.udp_sender());
    running.wait_for("the switch", |events, _| answers(events) == 1);
    // Two more waits: with a heartbeat now, nothing more is sent.
    thread::sleep(WAIT * 2);
    let recording = running.stop();
    drop(stream);

    assert_eq!(sentry.sim.posted(), [ON, OFF]);
    assert_eq!(gets(&sentry.sim), SENTRY_ASKED);
    assert!(sentry.sim.client_messages().is_empty());

    let events = recording.of(SWITCH);
    let [on, on_answer, off, off_answer] = events[..] else {
        panic!("{events:?}");
    };
    assert_eq!(on.dir, Direction::Out);
    assert_eq!(on.payload, switch_request(sentry.sim.port, ON));
    assert_eq!(off.dir, Direction::Out);
    assert_eq!(off.payload, switch_request(sentry.sim.port, OFF));
    for answer in [on_answer, off_answer] {
        assert_eq!(answer.dir, Direction::In);
        assert_eq!(answer.payload, Payload::text_or_bytes(ok("{}")));
    }
    let wait = u64::try_from(WAIT.as_nanos()).unwrap();
    assert!(on.t >= wait && on.t < 4 * wait, "sent at {} ns", on.t);
    assert!(off.t >= on.t + 2 * wait);
    assert!(off_answer.t <= recording.footer.t);

    let on_alert = recording.notes_with(SWITCH, ON);
    assert_eq!(on_alert.len(), 1, "{:?}", recording.notes);
    assert_eq!(on_alert[0].level, Level::Warn);
    assert_eq!(recording.notes_with(SWITCH, "as it was before").len(), 1);

    assert_eq!(
        recording.header.sources,
        [
            udp.as_str(),
            "ws:/",
            "ws:/stats",
            "http:GET /?action=get",
            "http:GET /settings/?action=get",
        ]
    );
    assert_eq!(recording.received("ws:/"), [b"on /"]);
    assert_eq!(recording.received("ws:/stats"), [b"on /stats"]);
    assert!(!recording.received(&udp).is_empty());
}

#[test]
fn sentry_gets_the_switch_again_when_the_heartbeat_is_lost() {
    let sentry = Sentry::start(false, true);
    let folder = Folder::new();
    let mut cfg = config(Profile::Sentry, &folder, sentry.sim.port);
    cfg.sentry_wait = WAIT;
    let running = start(cfg);
    let stream = sentry.stream(running.udp_sender());
    running.wait_for("the first switch", |events, _| answers(events) == 1);
    thread::sleep(Duration::from_millis(500));
    // It was switched off and on: its own mode again.
    sentry.compatible.store(false, Ordering::SeqCst);
    running.wait_for("the second switch", |events, _| answers(events) == 2);
    let recording = running.stop();
    drop(stream);

    // Turned off one time, also after it was turned on two times.
    assert_eq!(sentry.sim.posted(), [ON, ON, OFF]);
    assert_eq!(recording.notes_with(SWITCH, ON).len(), 2);
}

#[test]
fn sentry_with_keep_mode_is_left_switched() {
    let sentry = Sentry::start(false, true);
    let folder = Folder::new();
    let mut cfg = config(Profile::Sentry, &folder, sentry.sim.port);
    cfg.sentry_wait = WAIT;
    cfg.keep_mode = true;
    let running = start(cfg);
    let stream = sentry.stream(running.udp_sender());
    running.wait_for("the switch", |events, _| answers(events) == 1);
    let recording = running.stop();
    drop(stream);

    assert_eq!(sentry.sim.posted(), [ON]);
    assert!(sentry.compatible.load(Ordering::SeqCst));
    assert_eq!(recording.notes_with(SWITCH, "--keep-mode: ").len(), 1);
}

#[test]
fn sentry_whose_answer_is_bad_is_still_switched_back() {
    let sentry = Sentry::start(false, false);
    let folder = Folder::new();
    let mut cfg = config(Profile::Sentry, &folder, sentry.sim.port);
    cfg.sentry_wait = WAIT;
    let running = start(cfg);
    let stream = sentry.stream(running.udp_sender());
    running.wait_for("the switch", |events, _| answers(events) >= 1);
    let recording = running.stop();
    drop(stream);

    // The request reached it: it may have acted on it.
    let posted = sentry.sim.posted();
    assert_eq!(posted.first().map(String::as_str), Some(ON));
    assert_eq!(posted.last().map(String::as_str), Some(OFF));
    assert!(
        !recording
            .notes_with(SWITCH, "does not say that it worked")
            .is_empty()
    );
    assert!(!recording.notes_with(SWITCH, "status 500").is_empty());
    assert_eq!(recording.notes_with(SWITCH, "could not turn").len(), 1);
}

/// Records a Sentry for two waits and a half, and gives what was posted to it.
fn posted_to(compatible: bool, streams: bool, no_switch: bool) -> Vec<String> {
    let sentry = Sentry::start(compatible, true);
    let folder = Folder::new();
    let mut cfg = config(Profile::Sentry, &folder, sentry.sim.port);
    cfg.sentry_wait = WAIT;
    cfg.no_switch = no_switch;
    let running = start(cfg);
    let udp = running.udp_src();
    let stream = streams.then(|| sentry.stream(running.udp_sender()));
    thread::sleep(WAIT * 5 / 2);
    let recording = running.stop();
    drop(stream);

    assert_eq!(!recording.of(&udp).is_empty(), streams);
    assert_eq!(gets(&sentry.sim), SENTRY_ASKED);
    assert!(recording.of(SWITCH).is_empty());
    sentry.sim.posted()
}

#[test]
fn sentry_with_no_switch_is_sent_nothing() {
    assert!(posted_to(false, true, true).is_empty());
}

#[test]
fn sentry_that_has_a_heartbeat_is_sent_nothing() {
    assert!(posted_to(true, true, false).is_empty());
}

#[test]
fn sentry_that_sends_no_udp_is_sent_nothing() {
    assert!(posted_to(false, false, false).is_empty());
}
