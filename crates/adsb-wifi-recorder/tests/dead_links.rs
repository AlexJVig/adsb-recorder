//! A WebSocket connection that has died with no close: it is found by its
//! silence, and made again.

mod common;

use std::time::{Duration, Instant};

use adsb_recorder_core::record::{Level, Note};
use adsb_wifi_recorder::{Config, Profile};
use common::{Answer, Folder, Recording, Script, Sim, Then, config, ok, start};
use tungstenite::Message;

/// The silence that means death, where a healthy stream must live through it.
const SILENCE: Duration = Duration::from_secs(2);
/// The same, where nothing has to stay alive: the test is then quicker.
const SHORT: Duration = Duration::from_millis(300);
/// How far apart a lively stream speaks: many times in each `SILENCE`.
const EVERY: Duration = Duration::from_millis(100);

/// What is in the note of a steady stream that was found dead.
const DEAD: &str = "taken for dead";
/// What is in the note of a stream that followed a steady one.
const FOLLOWED: &str = "another stream of this receiver";

/// A receiver that answers every request, with these streams.
fn sim(ws: impl Fn(&str, usize) -> Script + Send + Sync + 'static) -> Sim {
    Sim::start(|_| Answer::Close(ok("{}")), ws)
}

fn with_silence(profile: Profile, folder: &Folder, sim: &Sim, silence: Duration) -> Config {
    let mut config = config(profile, folder, sim.port);
    config.ws_silence = silence;
    config
}

fn text(text: &str) -> Message {
    Message::text(text)
}

/// The times of the connects of a stream, as its notes have them.
fn connects(notes: &[Note], src: &str) -> Vec<Duration> {
    notes
        .iter()
        .filter(|n| n.src.as_deref() == Some(src) && n.note.starts_with("connected to "))
        .map(|n| Duration::from_nanos(n.t))
        .collect()
}

fn one_note<'a>(recording: &'a Recording, src: &str, with: &str) -> &'a Note {
    let notes = recording.notes_with(src, with);
    assert_eq!(notes.len(), 1, "{:?}", recording.notes);
    notes[0]
}

#[test]
fn a_dead_link_is_found_and_both_streams_connect_again() {
    let sim = sim(|path, number| match (path, number) {
        ("/status", 0) => Script::stay(vec![text("s1"), text("s2")]),
        ("/status", _) => Script::repeat(EVERY, text("s3")),
        ("/traffic", 0) => Script::stay(vec![text("t1")]),
        _ => Script::stay(vec![text("t2")]),
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SILENCE));
    running.wait_for("both second connections", |events, _| {
        let of = |src| events.iter().filter(move |e| e.src == src).count();
        of("ws:/status") >= 3 && of("ws:/traffic") >= 2
    });
    // The dead connections were dropped with no close frame.
    assert_eq!(sim.closes(), 0);
    assert_eq!(sim.connections("/status"), 2);
    assert_eq!(sim.connections("/traffic"), 2);
    let recording = running.stop();

    let status = recording.received("ws:/status");
    assert_eq!(status[..3], [b"s1", b"s2", b"s3"]);
    assert_eq!(recording.received("ws:/traffic"), [b"t1", b"t2"]);

    let dead = one_note(&recording, "ws:/status", DEAD);
    assert_eq!(dead.level, Level::Warn);
    assert!(dead.note.starts_with("no message for 2 s: "), "{dead:?}");
    let connected = connects(&recording.notes, "ws:/status");
    assert!(Duration::from_nanos(dead.t) - connected[0] >= SILENCE);

    let followed = one_note(&recording, "ws:/traffic", FOLLOWED);
    assert_eq!(followed.level, Level::Info);
    assert!(followed.t >= dead.t);
    assert!(recording.notes_with("ws:/traffic", DEAD).is_empty());
}

#[test]
fn a_stream_that_still_gets_messages_stays_when_the_steady_one_dies() {
    let sim = sim(|path, number| match (path, number) {
        ("/status", 0) => Script::stay(vec![text("s1")]),
        ("/status", _) => Script::repeat(EVERY, text("s2")),
        _ => Script::repeat(EVERY, text("t")),
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SILENCE));
    // The new try comes 2 s after the death: by then a stream that wrongly
    // followed would be gone.
    running.wait_for("the second status connection", |events, _| {
        events.iter().filter(|e| e.src == "ws:/status").count() >= 2
    });
    assert_eq!(sim.connections("/traffic"), 1);
    assert_eq!(sim.ended("/traffic"), 0);
    let recording = running.stop();

    one_note(&recording, "ws:/status", DEAD);
    assert!(recording.notes_with("ws:/traffic", FOLLOWED).is_empty());
    assert!(recording.of("ws:/traffic").len() > 20);
}

#[test]
fn a_message_from_just_before_the_death_does_not_keep_a_dead_stream() {
    // The traffic stream speaks after the status stream has said its last, and
    // well within the silence of the moment when that one is found dead.
    let sim = sim(|path, number| match (path, number) {
        ("/status", 0) => Script::stay(vec![text("s1")]),
        ("/status", _) => Script::repeat(EVERY, text("s2")),
        ("/traffic", 0) => Script {
            send: Vec::new(),
            then: Then::Once(SILENCE / 2, text("last")),
        },
        _ => Script::stay(vec![text("back")]),
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SILENCE));
    running.wait_for("the second traffic connection", |events, _| {
        events.iter().filter(|e| e.src == "ws:/traffic").count() >= 2
    });
    let recording = running.stop();

    assert_eq!(recording.received("ws:/traffic"), [&b"last"[..], b"back"]);
    let followed = one_note(&recording, "ws:/traffic", FOLLOWED);
    // Its own silence was counted to the end too.
    let last = recording.of("ws:/traffic")[0].t;
    assert!(Duration::from_nanos(followed.t - last) >= SILENCE);
}

/// A status stream that the receiver closes after half a silence, and that
/// speaks again and again once it is back, 2 s later.
fn closed_once(number: usize) -> Script {
    match number {
        0 => Script {
            send: vec![text("s1")],
            then: Then::Once(SILENCE / 2, Message::Close(None)),
        },
        _ => Script::repeat(EVERY, text("s2")),
    }
}

#[test]
fn a_silent_stream_connects_again_when_a_steady_one_is_closed() {
    let sim = sim(|path, number| match (path, number) {
        ("/status", _) => closed_once(number),
        ("/traffic", 0) => Script::stay(vec![text("t1")]),
        _ => Script::stay(vec![text("t2")]),
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SILENCE));
    running.wait_for("both second connections", |events, _| {
        let of = |src| events.iter().filter(move |e| e.src == src).count();
        of("ws:/status") >= 2 && of("ws:/traffic") >= 2
    });
    let recording = running.stop();

    assert_eq!(recording.received("ws:/traffic"), [b"t1", b"t2"]);
    let followed = one_note(&recording, "ws:/traffic", FOLLOWED);
    assert_eq!(followed.level, Level::Info);
    // For the loss itself: the steady stream was not back yet.
    let status = connects(&recording.notes, "ws:/status");
    assert!(
        Duration::from_nanos(followed.t) < status[1],
        "{followed:?} {status:?}"
    );
    one_note(
        &recording,
        "ws:/status",
        "the receiver closed the connection",
    );
    assert!(!recording.notes.iter().any(|n| n.note.contains(DEAD)));
}

#[test]
fn a_stream_that_gets_messages_after_a_steady_one_is_closed_stays() {
    let sim = sim(|path, number| match path {
        "/status" => closed_once(number),
        _ => Script::repeat(EVERY, text("t")),
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SILENCE));
    // A silence after the steady stream is back: by then a stream that wrongly
    // followed would be gone.
    let enough = usize::try_from(SILENCE.as_millis() / EVERY.as_millis()).unwrap();
    running.wait_for("a silence's worth after the return", |events, _| {
        events.iter().filter(|e| e.src == "ws:/status").count() > enough
    });
    assert_eq!(sim.connections("/status"), 2);
    assert_eq!(sim.connections("/traffic"), 1);
    assert_eq!(sim.ended("/traffic"), 0);
    let recording = running.stop();

    assert!(recording.notes_with("ws:/traffic", FOLLOWED).is_empty());
}

#[test]
fn a_message_between_the_loss_and_the_death_does_not_keep_a_dead_stream() {
    // The traffic stream speaks after the status stream was closed, and before
    // that one is back. Then its link is as good as dead: it says no more.
    let sim = sim(|path, number| match (path, number) {
        ("/status", _) => closed_once(number),
        ("/traffic", 0) => Script {
            send: Vec::new(),
            then: Then::Once(SILENCE * 3 / 4, text("last")),
        },
        _ => Script::stay(vec![text("back")]),
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SILENCE));
    running.wait_for("the second traffic connection", |events, _| {
        events.iter().filter(|e| e.src == "ws:/traffic").count() >= 2
    });
    let recording = running.stop();

    assert_eq!(recording.received("ws:/traffic"), [&b"last"[..], b"back"]);
    let followed = one_note(&recording, "ws:/traffic", FOLLOWED);
    let last = recording.of("ws:/traffic")[0].t;
    assert!(Duration::from_nanos(followed.t - last) >= SILENCE);
    // The message came between the two.
    let status = connects(&recording.notes, "ws:/status");
    let closed = one_note(
        &recording,
        "ws:/status",
        "the receiver closed the connection",
    );
    assert!(closed.t < last && Duration::from_nanos(last) < status[1]);
}

#[test]
fn a_steady_stream_that_speaks_or_pings_is_never_dropped() {
    let sim = sim(|path, _| match path {
        "/" => Script::repeat(EVERY, text("s")),
        // Pings only: they prove that the link lives.
        _ => Script::repeat(EVERY, Message::Ping("are you there".into())),
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Sentry, &folder, &sim, SILENCE));
    // So many messages, so far apart, take two silences at least.
    let enough = usize::try_from((2 * SILENCE).as_millis() / EVERY.as_millis()).unwrap();
    running.wait_for("two silences of messages", |events, _| {
        events.iter().filter(|e| e.src == "ws:/").count() > enough
    });
    assert_eq!((sim.connections("/"), sim.connections("/stats")), (1, 1));
    assert_eq!((sim.ended("/"), sim.ended("/stats")), (0, 0));
    let recording = running.stop();

    assert!(!recording.notes.iter().any(|n| n.note.contains(DEAD)));
    assert!(recording.received("ws:/stats").is_empty());
}

#[test]
fn a_rightly_silent_stream_stays_while_no_link_is_dead() {
    let sim = sim(|path, _| match path {
        "/status" => Script::repeat(EVERY, text("s")),
        _ => Script::stay(Vec::new()),
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SILENCE));
    let enough = usize::try_from((2 * SILENCE).as_millis() / EVERY.as_millis()).unwrap();
    running.wait_for("two silences of messages", |events, _| {
        events.iter().filter(|e| e.src == "ws:/status").count() > enough
    });
    assert_eq!(sim.connections("/traffic"), 1);
    assert_eq!(sim.ended("/traffic"), 0);
    let recording = running.stop();

    assert!(recording.notes_with("ws:/traffic", FOLLOWED).is_empty());
}

#[test]
fn the_stop_flag_ends_a_recording_while_a_stream_waits_to_connect_again() {
    let sim = sim(|_, _| Script::stay(Vec::new()));
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SHORT));
    // The receiver sees the drop at once: the wait of 2 s has just begun.
    running.wait_for("the drop", |_, _| sim.ended("/status") == 1);
    let started = Instant::now();
    let recording = running.stop();

    // A stream that slept through the flag would hold the end back for the 1 s
    // that the recorder waits for its sources, and 0.3 s more for its sink.
    let took = started.elapsed();
    assert!(took < Duration::from_secs(1), "the end took {took:?}");
    assert_eq!(sim.connections("/status"), 1);
    one_note(&recording, "ws:/status", DEAD);
    assert_eq!(recording.footer.reason, "stopped by the user");
}

#[test]
fn a_receiver_that_accepts_and_says_nothing_is_asked_less_and_less_often() {
    let sim = sim(|_, _| Script {
        send: Vec::new(),
        then: Then::Mute,
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SHORT));
    running.wait_for("the third connection", |_, notes| {
        connects(notes, "ws:/status").len() >= 3
    });
    let recording = running.stop();

    let connected = connects(&recording.notes, "ws:/status");
    assert!(connected[1] - connected[0] >= Duration::from_millis(2200));
    assert!(
        connected[2] - connected[1] >= Duration::from_millis(4200),
        "{connected:?}"
    );
    assert!(recording.notes_with("ws:/status", DEAD).len() >= 2);
}

#[test]
fn a_frame_brings_the_wait_back_to_its_start() {
    // The first connection says nothing, the second one message.
    let sim = sim(|path, number| Script {
        send: match (path, number) {
            ("/status", 1) => vec![text("s")],
            _ => Vec::new(),
        },
        then: Then::Mute,
    });
    let folder = Folder::new();
    let running = start(with_silence(Profile::Stratux, &folder, &sim, SHORT));
    running.wait_for("the third connection", |_, notes| {
        connects(notes, "ws:/status").len() >= 3
    });
    let recording = running.stop();

    let connected = connects(&recording.notes, "ws:/status");
    // 0.3 s of silence and 2 s of wait. With no start anew, 4 s of wait.
    assert!(
        connected[2] - connected[1] < Duration::from_secs(4),
        "{connected:?}"
    );
}
