//! ADS-B Wi-Fi Recorder: records what an ADS-B receiver sends to an EFB app
//! over Wi-Fi: UDP, WebSocket and HTTP.
//!
//! [`record`] runs one whole recording. The command `adsbrec-wifi` reads its
//! arguments with [`args::parse`] and calls it. The file that it makes is that
//! of [`adsb_recorder_core`], described in [`adsb_recorder_core::format`].
//!
//! ```no_run
//! use adsb_wifi_recorder::{Config, Profile, record};
//!
//! # fn main() -> std::io::Result<()> {
//! let mut config = Config::new(Profile::Stratux);
//! config.time_limit = Some(std::time::Duration::from_secs(60));
//! let summary = record(config, None)?;
//! println!("{summary}");
//! # Ok(())
//! # }
//! ```

#![warn(missing_docs)]

pub mod args;
mod hint;
mod http;
mod mode_switch;
mod profile;
mod udp;
mod websocket;

use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use adsb_recorder_core::clock::{default_file_name, unix_ms_now};
use adsb_recorder_core::session::{
    RunEnd, Session, SessionConfig, Sink, StatusMode, StopFlag, Summary,
};

pub use profile::Profile;
use profile::StreamPath;

/// How long a source waits for data before it looks at the stop flag.
const POLL: Duration = Duration::from_millis(250);

/// How long the end of a recording waits for the sources. One that is still
/// connecting after this is left to end by itself.
const JOIN_WAIT: Duration = Duration::from_secs(1);

const HTTP_PORT: u16 = 80;

/// The crate and its version, for the header of a recording.
const TOOL: &str = concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"));

/// What one recording needs to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The kind of receiver.
    pub profile: Profile,
    /// The receiver's address. `None` for the usual one of the profile. The
    /// generic profile connects to nothing and ignores it.
    pub host: Option<IpAddr>,
    /// The receiver's port for HTTP and WebSocket.
    pub http_port: u16,
    /// The UDP port to listen on. 0 lets the system choose one.
    pub udp_port: u16,
    /// The local address to listen on for UDP.
    pub bind: IpAddr,
    /// The file to make. It must not exist. `None` for the usual name in the
    /// current folder.
    pub out: Option<PathBuf>,
    /// How long to record. `None` for no limit.
    pub time_limit: Option<Duration>,
    /// What to show on the screen.
    pub status: StatusMode,
    /// Never send the Sentry's mode switch.
    pub no_switch: bool,
    /// Do not turn the Sentry's mode off again at the end.
    pub keep_mode: bool,
    /// How long UDP data must come with no heartbeat before the Sentry's mode
    /// switch is sent.
    pub sentry_wait: Duration,
    /// How long UDP must be silent, with a receiver that answers, before the
    /// Stratux hint.
    pub hint_after: Duration,
    /// How long a WebSocket stream that the receiver sends on at least each few
    /// seconds can be silent before its connection is taken for dead and made
    /// again. A stream that can rightly be silent follows such a one.
    pub ws_silence: Duration,
}

impl Config {
    /// The usual config of a profile: its own host, HTTP port 80, its UDP port
    /// on all local addresses, no time limit, and the status on standard error.
    pub fn new(profile: Profile) -> Config {
        Config {
            profile,
            host: None,
            http_port: HTTP_PORT,
            udp_port: profile.table().udp_port,
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            out: None,
            time_limit: None,
            status: StatusMode::Stderr,
            no_switch: false,
            keep_mode: false,
            sentry_wait: Duration::from_secs(8),
            hint_after: Duration::from_secs(10),
            ws_silence: Duration::from_secs(15),
        }
    }
}

/// Runs one whole recording: [`Recorder::bind`], then [`Recorder::record`].
pub fn record(config: Config, stop: Option<StopFlag>) -> io::Result<Summary> {
    Recorder::bind(config)?.record(stop)
}

/// A recording that is ready to start: its UDP port is open.
#[derive(Debug)]
pub struct Recorder {
    config: Config,
    socket: UdpSocket,
    udp_port: u16,
}

impl Recorder {
    /// Opens the UDP port, before anything is made or asked for, because a
    /// Stratux sends only to an open port. Fails if another program has it.
    pub fn bind(config: Config) -> io::Result<Recorder> {
        let socket = udp::bind(SocketAddr::new(config.bind, config.udp_port))?;
        let udp_port = socket.local_addr()?.port();
        Ok(Recorder {
            config,
            socket,
            udp_port,
        })
    }

    /// The UDP port that is open.
    pub fn udp_port(&self) -> u16 {
        self.udp_port
    }

    /// Records until the time limit, or until `stop` is set, and gives what the
    /// file holds. A Sentry is put back as it was before the file ends.
    pub fn record(self, stop: Option<StopFlag>) -> io::Result<Summary> {
        let Recorder {
            config,
            socket,
            udp_port,
        } = self;
        let table = config.profile.table();
        // A profile with no host of its own connects to nothing.
        let receiver = table
            .host
            .map(|usual| SocketAddr::new(config.host.unwrap_or(usual), config.http_port));
        let udp = format!("udp:{udp_port}");
        let path = config
            .out
            .clone()
            .unwrap_or_else(|| default_file_name(table.name, unix_ms_now()).into());

        let mut session_config = SessionConfig::new(&path, TOOL, table.name);
        session_config.sources = vec![udp.clone()];
        session_config.gdl90_sources = vec![udp.clone()];
        session_config.max_duration = config.time_limit;
        session_config.status = config.status;
        if let Some(address) = receiver {
            let websockets = table.websockets.iter().map(|ws| format!("ws:{}", ws.path));
            let gets = table.gets.iter().map(|path| format!("http:GET {path}"));
            session_config.sources.extend(websockets.chain(gets));
            let meta = &mut session_config.meta;
            meta.insert("host".to_owned(), address.ip().to_string());
            if address.port() != HTTP_PORT {
                meta.insert("http_port".to_owned(), address.port().to_string());
            }
        }

        let (mut session, sink, session_stop) = Session::create(session_config)?;
        // Also on an error: no source may stay behind.
        let _stop_at_the_end = StopAtEnd(session_stop.clone());
        if config.status != StatusMode::Quiet {
            // A closed terminal must not end a recording.
            let _ = writeln!(
                io::stderr(),
                "recording to {} (Ctrl-C stops)",
                path.display()
            );
        }

        let mut sources = Vec::new();
        if let Some(outside) = stop {
            sources.push(forward(outside, session_stop.clone())?);
        }
        let stop = session_stop;
        sources.push({
            let (udp, sink, stop) = (udp.clone(), sink.clone(), stop.clone());
            spawn("udp", move || udp::listen(&socket, &udp, &sink, &stop))?
        });

        let answered = Arc::new(AtomicBool::new(false));
        if let Some(address) = receiver {
            let link_changes = Arc::new(AtomicU64::new(0));
            for &StreamPath { path, steady } in table.websockets {
                let stream = websocket::Stream {
                    address,
                    path,
                    steady,
                    silence: config.ws_silence,
                    link_changes: Arc::clone(&link_changes),
                    sink: sink.clone(),
                    stop: stop.clone(),
                    answered: Arc::clone(&answered),
                };
                sources.push(spawn("websocket", move || stream.run())?);
            }
            let (sink, stop, answered) = (sink.clone(), stop.clone(), Arc::clone(&answered));
            sources.push(spawn("http", move || {
                ask(address, table.gets, &sink, &stop, &answered);
            })?);
        }
        if table.silent_udp_hint {
            let (udp, sink, stats, stop) =
                (udp.clone(), sink.clone(), session.stats(), stop.clone());
            let (after, answered) = (config.hint_after, Arc::clone(&answered));
            sources.push(spawn("hint", move || {
                hint::watch(&udp, after, &answered, &sink, &stats, &stop);
            })?);
        }

        let mut mode_switch = None;
        if let (Some(switch), Some(address), false) =
            (table.mode_switch, receiver, config.no_switch)
        {
            let switcher = Arc::new(mode_switch::Switcher {
                address,
                switch,
                udp,
                wait: config.sentry_wait,
                keep_mode: config.keep_mode,
                screen: config.status,
                sink: sink.clone(),
                stats: session.stats(),
                stop: stop.clone(),
                turned_on: AtomicBool::new(false),
            });
            let watching = Arc::clone(&switcher);
            let thread = spawn("mode switch", move || watching.watch())?;
            mode_switch = Some((switcher, thread));
        }

        let run = session.run();
        join_within(sources, JOIN_WAIT);
        // Before an error of `run` is returned: a receiver must be put back
        // also when the file could not be written.
        if let Some((switcher, thread)) = mode_switch {
            // Waited for without a limit: it can be in the middle of turning
            // the mode on. Its requests have limits of their own.
            let _ = thread.join();
            switcher.restore();
        }
        run?;
        let reason = session.ended_by().map_or("ended", RunEnd::reason);
        session.finish(reason)
    }
}

/// Asks for each path, one after the other.
fn ask(address: SocketAddr, paths: &[&str], sink: &Sink, stop: &StopFlag, answered: &AtomicBool) {
    for path in paths {
        if stop.is_stopped() {
            break;
        }
        if http::exchange(address, "GET", path, None, sink, Some(stop)).ok {
            answered.store(true, Ordering::SeqCst);
        }
    }
}

/// Makes the caller's stop flag stop the session, which has its own.
fn forward(outside: StopFlag, session: StopFlag) -> io::Result<JoinHandle<()>> {
    spawn("stop", move || {
        while !session.is_stopped() {
            if outside.is_stopped() {
                session.stop();
            }
            thread::sleep(Duration::from_millis(20));
        }
    })
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name(format!("adsbrec {name}"))
        .spawn(work)
}

fn join_within(threads: Vec<JoinHandle<()>>, wait: Duration) {
    let deadline = Instant::now() + wait;
    for thread in threads {
        while !thread.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if thread.is_finished() {
            // A panic of a source was already shown. The file is still ended.
            let _ = thread.join();
        }
    }
}

struct StopAtEnd(StopFlag);

impl Drop for StopAtEnd {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// The receiver as `Host` and `Origin` headers and URLs name it: the port only
/// if it is not 80.
fn authority(address: SocketAddr) -> String {
    let full = address.to_string();
    match full.strip_suffix(":80") {
        Some(host) => host.to_owned(),
        None => full,
    }
}

/// True for an error that only says that nothing came yet.
fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

fn sleep_unless_stopped(time: Duration, stop: &StopFlag) {
    let end = Instant::now() + time;
    while !stop.is_stopped() {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        thread::sleep(left.min(Duration::from_millis(50)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_80_is_not_named() {
        let name = |text: &str| authority(text.parse().unwrap());
        assert_eq!(name("192.168.10.1:80"), "192.168.10.1");
        assert_eq!(name("192.168.10.1:8080"), "192.168.10.1:8080");
        assert_eq!(name("[::1]:80"), "[::1]");
    }

    #[test]
    fn the_profiles_have_their_names_and_hosts() {
        for name in ["stratux", "sentry", "generic"] {
            assert_eq!(Profile::from_name(name).unwrap().name(), name);
        }
        assert_eq!(Profile::from_name("Stratux"), None);
        let host = |profile: Profile| profile.table().host.map(|ip| ip.to_string());
        assert_eq!(host(Profile::Stratux).as_deref(), Some("192.168.10.1"));
        assert_eq!(host(Profile::Sentry).as_deref(), Some("192.168.4.1"));
        assert_eq!(host(Profile::Generic), None);
    }

    #[test]
    fn no_profile_asks_for_the_settings() {
        // The one exception, for now. It is not confirmed what a Sentry answers
        // there: if it holds a password, this path must go too.
        let allowed = (Profile::Sentry, "/settings/?action=get");
        for profile in Profile::ALL {
            for &path in profile.table().gets {
                assert!(
                    (profile, path) == allowed || !path.to_ascii_lowercase().contains("settings"),
                    "{} asks for {path}: settings hold passwords, and a recording is shared",
                    profile.name()
                );
            }
        }
    }

    #[test]
    fn these_streams_are_steady() {
        let steady = |profile: Profile| {
            profile
                .table()
                .websockets
                .iter()
                .map(|ws| (ws.path, ws.steady))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            steady(Profile::Stratux),
            [("/traffic", false), ("/status", true)]
        );
        assert_eq!(steady(Profile::Sentry), [("/", true), ("/stats", true)]);
        assert_eq!(steady(Profile::Generic), []);
    }

    #[test]
    fn only_the_sentry_has_something_to_send() {
        assert!(Profile::Stratux.table().mode_switch.is_none());
        assert!(Profile::Generic.table().mode_switch.is_none());
        assert!(Profile::Sentry.table().mode_switch.is_some());
    }
}
