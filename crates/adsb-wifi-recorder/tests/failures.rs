//! What goes wrong: it is noted, and the recording goes on.

mod common;

use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::thread;
use std::time::Duration;

use adsb_recorder_core::record::{Level, Payload};
use adsb_wifi_recorder::{Profile, Recorder};
use common::{Answer, Folder, Script, Sim, Then, config, ok, start};
use tungstenite::Message;

/// What only the Stratux hint says.
const HINT: &str = "no UDP data arrives";

#[test]
fn a_closed_stream_is_opened_again() {
    let sim = Sim::start(
        |_| Answer::Close(ok("{}")),
        |path, number| match (path, number) {
            ("/traffic", 0) => Script {
                send: vec![Message::text("one")],
                then: Then::Close,
            },
            ("/traffic", _) => Script::stay(vec![Message::text("two")]),
            _ => Script::stay(Vec::new()),
        },
    );
    let folder = Folder::new();
    let running = start(config(Profile::Stratux, &folder, sim.port));
    running.wait_for("the second connection", |events, _| {
        events.iter().filter(|e| e.src == "ws:/traffic").count() == 2
    });
    let recording = running.stop();

    assert_eq!(recording.received("ws:/traffic"), [b"one", b"two"]);
    let notes: Vec<&str> = recording
        .notes
        .iter()
        .filter(|n| n.src.as_deref() == Some("ws:/traffic"))
        .filter(|n| !n.note.contains("data"))
        .inspect(|n| assert_eq!(n.level, Level::Info))
        .map(|n| n.note.as_str())
        .collect();
    let url = format!("connected to ws://127.0.0.1:{}/traffic", sim.port);
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert_eq!(notes[0], url);
    assert!(
        notes[1].starts_with("disconnected: the receiver closed the connection"),
        "{notes:?}"
    );
    assert_eq!(notes[2], url);
    assert_eq!(notes[3], "disconnected: the recording ends");
    // The new try came after its 2 s.
    let times: Vec<u64> = recording.of("ws:/traffic").iter().map(|e| e.t).collect();
    assert!(times[1] - times[0] >= 1_900_000_000, "{times:?}");
}

#[test]
fn bad_answers_are_noted_and_kept_and_the_recording_goes_on() {
    const GARBAGE: &[u8] = b"\x00\xffthis is not HTTP";
    const FAILED: &[u8] = b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n";
    let sim = Sim::start(
        |request| {
            Answer::Close(match request.path() {
                "/getStatus" => GARBAGE.to_vec(),
                "/getSituation" => Vec::new(),
                _ => FAILED.to_vec(),
            })
        },
        |_, _| Script::stay(Vec::new()),
    );
    let folder = Folder::new();
    let running = start(config(Profile::Stratux, &folder, sim.port));
    running.wait_for("the last request's note", |_, notes| {
        notes.iter().any(|n| n.note.contains("status 500"))
    });
    running.send_udp(b"after all that");
    let udp = running.udp_src();
    running.wait_for("the datagram", |events, _| {
        events.iter().any(|e| e.src.starts_with("udp:"))
    });
    let recording = running.stop();

    let status = "http:GET /getStatus";
    assert_eq!(recording.received(status), [GARBAGE]);
    assert!(matches!(recording.of(status)[1].payload, Payload::Bytes(_)));
    assert_eq!(recording.notes_with(status, "not HTTP").len(), 1);

    let situation = "http:GET /getSituation";
    assert!(recording.received(situation).is_empty());
    assert_eq!(recording.of(situation).len(), 1, "the request is kept");
    assert_eq!(recording.notes_with(situation, "no answer").len(), 1);

    let towers = "http:GET /getTowers";
    assert_eq!(recording.received(towers), [FAILED]);
    assert_eq!(recording.notes_with(towers, "status 500").len(), 1);

    assert_eq!(recording.received(&udp), [b"after all that"]);
}

#[test]
fn an_answer_that_is_cut_is_noted_and_kept() {
    const CUT: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nabc";
    let sim = Sim::start(
        |_| Answer::Close(CUT.to_vec()),
        |_, _| Script::stay(Vec::new()),
    );
    let folder = Folder::new();
    let running = start(config(Profile::Stratux, &folder, sim.port));
    running.wait_for("the last request's note", |_, notes| {
        notes.iter().any(|n| {
            n.src.as_deref() == Some("http:GET /getTowers") && n.note.contains("may not be whole")
        })
    });
    let recording = running.stop();

    let towers = "http:GET /getTowers";
    assert_eq!(recording.received(towers), [CUT]);
    let cut = recording.notes_with(towers, "before the end");
    assert_eq!(cut.len(), 1);
    assert_eq!(cut[0].level, Level::Warn);
}

#[test]
fn a_receiver_that_refuses_is_noted_and_udp_is_still_recorded() {
    // A port on which nothing listens.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let folder = Folder::new();
    let mut cfg = config(Profile::Stratux, &folder, port);
    cfg.hint_after = Duration::from_millis(500);
    let running = start(cfg);
    let udp = running.udp_src();
    running.wait_for("six failures", |_, notes| {
        notes
            .iter()
            .filter(|n| n.note.contains("cannot connect"))
            .count()
            >= 6
    });
    thread::sleep(Duration::from_secs(1));
    running.send_udp(b"still here");
    running.wait_for("the datagram", |events, _| !events.is_empty());
    let recording = running.stop();

    for src in ["ws:/traffic", "ws:/status"] {
        assert!(!recording.notes_with(src, "cannot connect").is_empty());
    }
    for path in ["/getStatus", "/getSituation", "/getTowers"] {
        let src = format!("http:GET {path}");
        assert_eq!(recording.notes_with(&src, "cannot connect").len(), 1);
        assert!(recording.of(&src).is_empty(), "nothing was sent");
    }
    assert_eq!(recording.received(&udp), [b"still here"]);
    // No hint: nothing has answered, so nothing says the receiver is there.
    assert!(recording.notes_with(&udp, HINT).is_empty());
}

#[test]
fn a_stratux_that_answers_with_no_udp_gets_the_hint_one_time() {
    let sim = Sim::quiet();
    let folder = Folder::new();
    let mut cfg = config(Profile::Stratux, &folder, sim.port);
    cfg.hint_after = Duration::from_secs(1);
    let running = start(cfg);
    let udp = running.udp_src();
    running.wait_for("the hint", |_, notes| {
        notes.iter().any(|n| n.note.contains(HINT))
    });
    thread::sleep(Duration::from_millis(1500));
    let recording = running.stop();

    let hints = recording.notes_with(&udp, HINT);
    assert_eq!(hints.len(), 1, "{:?}", recording.notes);
    assert_eq!(hints[0].level, Level::Warn);
    // Both causes, the blocked program first.
    let blocked = hints[0].note.find("System Settings, Network, Firewall");
    let stealth = hints[0].note.find("stealth mode");
    assert!(blocked.is_some() && blocked < stealth, "{}", hints[0].note);
    assert!(hints[0].t >= 1_000_000_000);
}

#[test]
fn a_udp_port_in_use_fails_before_the_file_is_made() {
    let holder = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = holder.local_addr().unwrap().port();
    let folder = Folder::new();
    let mut cfg = config(Profile::Stratux, &folder, 1);
    cfg.udp_port = port;
    let error = Recorder::bind(cfg).unwrap_err().to_string();
    assert!(error.contains(&format!("UDP port {port}")), "{error}");
    assert!(error.contains("in use"), "{error}");
    assert!(error.contains("EFB"), "{error}");
    assert!(!folder.file().exists());
}
