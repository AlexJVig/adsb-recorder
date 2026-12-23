//! A running recording: sources on their own threads give events to a
//! [`Sink`], and one loop, [`Session::run`], writes them.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::clock::Clock;
use crate::record::{Direction, Event, Header, Level, Note, Payload};
use crate::stats::{Stats, StatsHandle};
use crate::status::{self, Alarm, AlarmKind, SilenceWatch};
use crate::writer::RecordingWriter;

const NS_PER_SECOND: u64 = 1_000_000_000;

/// How long `run` waits for a record before it looks at the time again.
const WAIT: Duration = Duration::from_millis(50);

/// The most records taken before `run` looks at the time again, so that a
/// flood cannot stop the sync, the status or the stop flag.
const BATCH: usize = 10_000;

/// How long `finish` waits for records that are still on their way.
const GRACE: Duration = Duration::from_millis(300);

/// Between status lines when the screen is not a terminal, in seconds.
const PLAIN_EVERY: u64 = 10;

/// What a session shows on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusMode {
    /// The status line, the alarms and the summary, on standard error.
    Stderr,
    /// Nothing at all.
    Quiet,
}

/// What a session needs to know at its start.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// The file to make. It must not exist.
    pub out_path: PathBuf,
    /// The crate and its version, such as `adsb-wifi-recorder 0.1.0`.
    pub tool: String,
    /// The device profile.
    pub profile: String,
    /// The `src` labels that are planned, for the header and the status.
    pub sources: Vec<String>,
    /// Small facts for a person, for the header.
    pub meta: BTreeMap<String, String>,
    /// The `src` labels whose payloads are GDL 90.
    pub gdl90_sources: Vec<String>,
    /// How long a source can give nothing before the alarm. `Duration::MAX`
    /// means no silence alarm.
    pub silence_alarm: Duration,
    /// How long to record, from the start. `None` for no limit.
    pub max_duration: Option<Duration>,
    /// What to show on the screen.
    pub status: StatusMode,
    /// Short names for the status line, by `src` label. A source with no name
    /// here is shown by its label. The file, the alarms, the alerts and the
    /// summary always have the label.
    pub status_names: BTreeMap<String, String>,
}

impl SessionConfig {
    /// A config with no sources and no meta, a silence alarm of 5 seconds, no
    /// time limit, and the status on standard error, with no short names.
    pub fn new(
        out_path: impl Into<PathBuf>,
        tool: impl Into<String>,
        profile: impl Into<String>,
    ) -> SessionConfig {
        SessionConfig {
            out_path: out_path.into(),
            tool: tool.into(),
            profile: profile.into(),
            sources: Vec::new(),
            meta: BTreeMap::new(),
            gdl90_sources: Vec::new(),
            silence_alarm: Duration::from_secs(5),
            max_duration: None,
            status: StatusMode::Stderr,
            status_names: BTreeMap::new(),
        }
    }
}

/// Says that the recording is to end. All clones are the same flag.
#[derive(Clone, Debug, Default)]
pub struct StopFlag(Arc<AtomicBool>);

impl StopFlag {
    /// A flag that is not set.
    pub fn new() -> StopFlag {
        StopFlag::default()
    }

    /// Sets the flag.
    pub fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// True once the flag is set.
    pub fn is_stopped(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Makes Ctrl-C set the flag. A second Ctrl-C ends the process at once, with
/// status 130. A process can do this only one time: a second call fails.
///
/// On Unix the same is done for SIGTERM and for SIGHUP (a closed terminal
/// window), so that those also end a recording with its footer, and a link
/// crate can still put a receiver back as it was.
pub fn install_ctrl_c(stop: &StopFlag) -> io::Result<()> {
    let stop = stop.clone();
    let mut pressed = false;
    ctrlc::set_handler(move || {
        if pressed {
            std::process::exit(130);
        }
        pressed = true;
        stop.stop();
    })
    .map_err(io::Error::other)
}

#[derive(Debug)]
enum Message {
    Event(Event),
    Note(Note),
    Alert(Note),
}

impl Message {
    fn t(&self) -> u64 {
        match self {
            Message::Event(event) => event.t,
            Message::Note(note) | Message::Alert(note) => note.t,
        }
    }
}

/// Takes what the sources give. Each source thread has its own clone.
///
/// No method blocks on the disk. When the session has ended, they do nothing.
#[derive(Clone, Debug)]
pub struct Sink {
    sender: Sender<Message>,
    clock: Clock,
}

impl Sink {
    /// Records one unit. Its time is the time of this call, so call it as soon
    /// as the unit arrives.
    pub fn event(&self, src: &str, dir: Direction, peer: Option<String>, payload: Payload) {
        self.send(Message::Event(Event {
            t: self.clock.now_ns(),
            src: src.to_owned(),
            dir,
            peer,
            payload,
        }));
    }

    /// Writes a note into the file.
    pub fn note(&self, level: Level, src: Option<&str>, text: impl Into<String>) {
        self.send(Message::Note(self.make_note(level, src, text.into())));
    }

    /// Writes a warning note into the file and shows it on the screen as a full
    /// line that stays. For what a person must see now.
    pub fn alert(&self, src: Option<&str>, text: impl Into<String>) {
        self.send(Message::Alert(self.make_note(
            Level::Warn,
            src,
            text.into(),
        )));
    }

    /// Nanoseconds since the start of the recording.
    pub fn now_ns(&self) -> u64 {
        self.clock.now_ns()
    }

    fn make_note(&self, level: Level, src: Option<&str>, note: String) -> Note {
        Note {
            t: self.clock.now_ns(),
            level,
            src: src.map(str::to_owned),
            note,
        }
    }

    fn send(&self, message: Message) {
        // It fails only when the session has ended, and then nothing is wanted.
        let _ = self.sender.send(message);
    }
}

/// Why [`Session::run`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunEnd {
    /// The stop flag was set, for example by Ctrl-C.
    StopFlag,
    /// The time limit of the config was reached.
    TimeLimit,
    /// Every [`Sink`] was dropped.
    NoSink,
}

impl RunEnd {
    /// A text for the footer.
    pub fn reason(self) -> &'static str {
        match self {
            RunEnd::StopFlag => "stopped by the user",
            RunEnd::TimeLimit => "time limit reached",
            RunEnd::NoSink => "all sources ended",
        }
    }
}

/// The count of one source in a [`Summary`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSummary {
    /// The `src` label.
    pub src: String,
    /// Its events, `in` and `out`.
    pub events: u64,
    /// The sum of their payload sizes in bytes.
    pub bytes: u64,
}

/// What a finished recording holds. Its `Display` form is the text that
/// [`Session::finish`] shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// The file.
    pub path: PathBuf,
    /// From the start to the footer.
    pub duration: Duration,
    /// The number of events.
    pub events: u64,
    /// The sum of the payload sizes in bytes.
    pub bytes: u64,
    /// The counts for each source, the planned ones first.
    pub sources: Vec<SourceSummary>,
    /// The size of the file in bytes.
    pub file_size: u64,
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let duration = u64::try_from(self.duration.as_nanos()).unwrap_or(u64::MAX);
        writeln!(
            f,
            "recorded {}: {} events, {}",
            status::format_elapsed(duration),
            self.events,
            status::format_size(self.bytes)
        )?;
        for source in &self.sources {
            writeln!(
                f,
                "  {}: {} events, {}",
                source.src,
                source.events,
                status::format_size(source.bytes)
            )?;
        }
        write!(
            f,
            "file: {} ({})",
            self.path.display(),
            status::format_size(self.file_size)
        )
    }
}

/// The screen on standard error. Errors in writing to it are ignored: a closed
/// terminal must not end a recording.
#[derive(Debug)]
struct Screen {
    mode: StatusMode,
    terminal: bool,
    /// The number of characters of a status line that is still open.
    open: Option<usize>,
    next_plain: u64,
}

impl Screen {
    fn new(mode: StatusMode, terminal: bool) -> Screen {
        Screen {
            mode,
            terminal,
            open: None,
            next_plain: PLAIN_EVERY,
        }
    }

    fn status(&mut self, line: &str, second: u64) {
        let text = self.status_text(line, second);
        put(&text);
    }

    fn line(&mut self, line: &str) {
        let text = self.line_text(line);
        put(&text);
    }

    fn close(&mut self) {
        if self.open.take().is_some() {
            put("\n");
        }
    }

    /// What to write to show the status at this second.
    fn status_text(&mut self, line: &str, second: u64) -> String {
        if self.mode == StatusMode::Quiet {
            return String::new();
        }
        if !self.terminal {
            if second < self.next_plain {
                return String::new();
            }
            self.next_plain = (second / PLAIN_EVERY + 1) * PLAIN_EVERY;
            return format!("{line}\n");
        }
        let width = line.chars().count();
        let before = self.open.replace(width).unwrap_or(0);
        if cfg!(unix) {
            // Line wrap is off while the line is written. A wrapped line could
            // not be renewed with `\r`: each second would add a new one.
            format!("\r\x1b[2K\x1b[?7l{line}\x1b[?7h")
        } else {
            format!("\r{line}{}", " ".repeat(before.saturating_sub(width)))
        }
    }

    /// What to write to add a full line that stays.
    fn line_text(&mut self, line: &str) -> String {
        if self.mode == StatusMode::Quiet {
            return String::new();
        }
        match self.open.take() {
            None => format!("{line}\n"),
            Some(_) if cfg!(unix) => format!("\r\x1b[2K{line}\n"),
            Some(width) => format!("\r{}\r{line}\n", " ".repeat(width)),
        }
    }
}

fn put(text: &str) {
    if !text.is_empty() {
        let _ = io::stderr().write_all(text.as_bytes());
    }
}

/// One recording.
///
/// The session holds no sender of its own, so that [`Session::run`] can end
/// when every [`Sink`] is dropped.
#[derive(Debug)]
pub struct Session {
    records: Receiver<Message>,
    writer: RecordingWriter<std::fs::File>,
    stats: StatsHandle,
    watch: SilenceWatch,
    screen: Screen,
    status_names: BTreeMap<String, String>,
    clock: Clock,
    stop: StopFlag,
    out_path: PathBuf,
    limit_ns: Option<u64>,
    next_tick_ns: u64,
    ended_by: Option<RunEnd>,
}

impl Session {
    /// Makes the file and writes the header. Fails if the file exists: nothing
    /// is ever written over.
    pub fn create(cfg: SessionConfig) -> io::Result<(Session, Sink, StopFlag)> {
        let clock = Clock::start();
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&cfg.out_path)
            .map_err(|error| {
                let path = cfg.out_path.display();
                io::Error::new(error.kind(), format!("cannot create {path}: {error}"))
            })?;
        let stats = Stats::new(&cfg.sources, &cfg.gdl90_sources);
        let header = Header {
            started_unix_ms: clock.started_unix_ms(),
            started_utc: clock.started_utc(),
            tool: cfg.tool,
            profile: cfg.profile,
            os: std::env::consts::OS.to_owned(),
            sources: cfg.sources,
            meta: cfg.meta,
        };
        let mut writer = RecordingWriter::new(file, &header)?;
        writer.sync()?;
        let (sender, records) = mpsc::channel();
        let stop = StopFlag::new();
        let session = Session {
            records,
            writer,
            stats: StatsHandle::new(stats, clock),
            watch: SilenceWatch::new(cfg.silence_alarm),
            screen: Screen::new(cfg.status, io::stderr().is_terminal()),
            status_names: cfg.status_names,
            clock,
            stop: stop.clone(),
            out_path: cfg.out_path,
            limit_ns: cfg
                .max_duration
                .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
            next_tick_ns: NS_PER_SECOND,
            ended_by: None,
        };
        Ok((session, Sink { sender, clock }, stop))
    }

    /// A handle to the counters, for other threads.
    pub fn stats(&self) -> StatsHandle {
        self.stats.clone()
    }

    /// Writes what the sinks give, until the stop flag, the time limit, or no
    /// sink is left. Each second it syncs the file and shows the status.
    ///
    /// When it returns, also with an error, the stop flag is set, so that the
    /// sources end. Records can still be added until [`Session::finish`].
    pub fn run(&mut self) -> io::Result<()> {
        let ended = self.write_until_the_end();
        self.stop.stop();
        self.screen.close();
        self.ended_by = Some(ended?);
        Ok(())
    }

    /// Why the last [`Session::run`] returned. `None` before it, or if it
    /// returned an error.
    pub fn ended_by(&self) -> Option<RunEnd> {
        self.ended_by
    }

    /// Writes the records that are still on their way, then the footer, and
    /// syncs. Shows a summary unless the status is quiet.
    ///
    /// Every record that was given before this call is written. For records
    /// given during the call, it waits 300 ms; it does not wait when every
    /// [`Sink`] is dropped.
    pub fn finish(self, reason: &str) -> io::Result<Summary> {
        self.finish_within(reason, GRACE)
    }

    fn finish_within(mut self, reason: &str, grace: Duration) -> io::Result<Summary> {
        let called_ns = self.clock.now_ns();
        let deadline = Instant::now() + grace;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(message) = self.records.recv_timeout(left) else {
                break;
            };
            // After the grace time, only what was given before the call is
            // still taken, however long it takes to write it.
            if left.is_zero() && message.t() > called_ns {
                break;
            }
            self.take(message)?;
        }
        self.screen.close();
        let sources = self
            .stats
            .snapshot()
            .sources
            .into_iter()
            .map(|source| SourceSummary {
                src: source.src,
                events: source.events,
                bytes: source.bytes,
            })
            .collect();
        let (footer, file) = self.writer.finish(self.clock.now_ns(), reason)?;
        let summary = Summary {
            path: self.out_path,
            duration: Duration::from_nanos(footer.t),
            events: footer.events,
            bytes: footer.bytes,
            sources,
            file_size: file.metadata()?.len(),
        };
        self.screen.line(&summary.to_string());
        Ok(summary)
    }

    fn write_until_the_end(&mut self) -> io::Result<RunEnd> {
        loop {
            if self.stop.is_stopped() {
                return Ok(RunEnd::StopFlag);
            }
            let mut wait = WAIT;
            if let Some(limit) = self.limit_ns {
                let left = limit.saturating_sub(self.clock.now_ns());
                if left == 0 {
                    return Ok(RunEnd::TimeLimit);
                }
                wait = wait.min(Duration::from_nanos(left));
            }
            match self.records.recv_timeout(wait) {
                Ok(message) => {
                    self.take(message)?;
                    for _ in 1..BATCH {
                        let Ok(message) = self.records.try_recv() else {
                            break;
                        };
                        self.take(message)?;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    // A source that sees the flag drops its sink at once, so
                    // the sinks can be gone before the flag is looked at.
                    return Ok(if self.stop.is_stopped() {
                        RunEnd::StopFlag
                    } else {
                        RunEnd::NoSink
                    });
                }
            }
            self.tick()?;
        }
    }

    fn take(&mut self, message: Message) -> io::Result<()> {
        match message {
            Message::Event(event) => {
                self.writer.write_event(&event)?;
                self.stats.record(&event);
                if event.dir == Direction::In
                    && let Some(alarm) = self.watch.data(&event.src, event.t)
                {
                    self.raise(alarm)?;
                }
            }
            Message::Note(note) => self.writer.write_note(&note)?,
            Message::Alert(note) => {
                self.writer.write_note(&note)?;
                let line = status::alert_line(note.t, note.src.as_deref(), &note.note);
                self.screen.line(&line);
            }
        }
        Ok(())
    }

    /// Looks for silent sources, and once each second syncs and shows the
    /// status.
    fn tick(&mut self) -> io::Result<()> {
        let now = self.clock.now_ns();
        for alarm in self.watch.check(now) {
            self.raise(alarm)?;
        }
        if now >= self.next_tick_ns {
            let second = now / NS_PER_SECOND;
            self.next_tick_ns = (second + 1) * NS_PER_SECOND;
            self.writer.sync()?;
            if self.screen.mode != StatusMode::Quiet {
                let line = self.status_line();
                self.screen.status(&line, second);
            }
        }
        Ok(())
    }

    fn status_line(&self) -> String {
        status::status_line(&self.stats.snapshot(), &self.status_names)
    }

    fn raise(&mut self, alarm: Alarm) -> io::Result<()> {
        self.screen.line(&alarm.line());
        self.writer.write_note(&Note {
            t: alarm.at_ns,
            level: match alarm.kind {
                AlarmKind::Silent => Level::Warn,
                AlarmKind::Back => Level::Info,
            },
            note: alarm.note_text(),
            src: Some(alarm.src),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(test: &str) -> PathBuf {
        let nanos = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let name = format!(
            "adsbrec-core-unit-{test}-{}-{nanos}.jsonl",
            std::process::id()
        );
        std::env::temp_dir().join(name)
    }

    #[test]
    fn what_was_given_before_finish_is_written_with_no_grace_time_left() {
        let path = temp_path("finish");
        let mut cfg = SessionConfig::new(&path, "test", "generic");
        cfg.status = StatusMode::Quiet;
        let (session, sink, _stop) = Session::create(cfg).unwrap();
        for _ in 0..100 {
            sink.event("udp:1", Direction::In, None, Payload::Bytes(vec![1]));
        }
        // `run` was never called, and the sink is still here.
        let summary = session.finish_within("at once", Duration::ZERO);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(summary.unwrap().events, 100);
    }

    #[test]
    fn the_status_line_has_the_short_names_of_the_config() {
        let path = temp_path("names");
        let mut cfg = SessionConfig::new(&path, "test", "generic");
        cfg.status = StatusMode::Quiet;
        cfg.sources = vec!["ble:long".to_owned(), "udp:1".to_owned()];
        cfg.status_names = BTreeMap::from([("ble:long".to_owned(), "ble:s".to_owned())]);
        let (session, _sink, _stop) = Session::create(cfg).unwrap();
        let line = session.status_line();
        drop(session);
        std::fs::remove_file(&path).unwrap();
        assert!(line.contains("  ble:s waiting  udp:1 waiting"), "{line}");
    }

    #[test]
    fn quiet_shows_nothing() {
        let mut screen = Screen::new(StatusMode::Quiet, true);
        assert_eq!(screen.status_text("a", 100), "");
        assert_eq!(screen.line_text("b"), "");
    }

    #[test]
    fn not_a_terminal_gives_one_line_each_ten_seconds() {
        let mut screen = Screen::new(StatusMode::Stderr, false);
        let shown: Vec<u64> = (1..=25)
            .chain([47, 49, 50])
            .filter(|&second| !screen.status_text("s", second).is_empty())
            .collect();
        assert_eq!(shown, [10, 20, 47, 50]);
        assert_eq!(screen.line_text("!! alarm"), "!! alarm\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_terminal_renews_one_line_and_keeps_the_alarms() {
        let mut screen = Screen::new(StatusMode::Stderr, true);
        assert_eq!(screen.line_text("first"), "first\n");
        assert_eq!(screen.status_text("one", 1), "\r\x1b[2K\x1b[?7lone\x1b[?7h");
        assert_eq!(screen.status_text("two", 2), "\r\x1b[2K\x1b[?7ltwo\x1b[?7h");
        assert_eq!(screen.line_text("!! alarm"), "\r\x1b[2K!! alarm\n");
        assert_eq!(screen.line_text("next"), "next\n");
    }

    #[test]
    fn the_summary_text() {
        let summary = Summary {
            path: PathBuf::from("a.jsonl"),
            duration: Duration::from_secs(744),
            events: 3,
            bytes: 41_200_000,
            sources: vec![SourceSummary {
                src: "udp:4000".to_owned(),
                events: 3,
                bytes: 41_200_000,
            }],
            file_size: 90_000_000,
        };
        assert_eq!(
            summary.to_string(),
            "recorded 00:12:24: 3 events, 41.2 MB\n  \
             udp:4000: 3 events, 41.2 MB\n\
             file: a.jsonl (90.0 MB)"
        );
    }

    #[test]
    fn clones_of_a_stop_flag_are_one_flag() {
        let flag = StopFlag::new();
        let clone = flag.clone();
        assert!(!flag.is_stopped());
        clone.stop();
        assert!(flag.is_stopped());
    }

    #[test]
    fn the_sink_goes_to_other_threads() {
        fn shared<T: Clone + Send + Sync + 'static>() {}
        shared::<Sink>();
        shared::<StopFlag>();
    }
}
