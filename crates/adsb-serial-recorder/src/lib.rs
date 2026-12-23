//! ADS-B Serial Recorder: records what an ADS-B receiver sends over a serial
//! port or a USB serial cable.
//!
//! It only reads. Nothing is ever written to the port.
//!
//! [`record`] makes one recording, in the format of `docs/FORMAT.md`.
//! [`list_ports`] lists the serial ports of the system. See `docs/DESIGN.md`
//! in the repository.

#![warn(missing_docs)]

mod list;
mod reading;

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use adsb_recorder_core::session::{RunEnd, Session, SessionConfig, StatusMode, StopFlag, Summary};

pub use list::list_ports;

/// The speed of a port when no other is given, in baud.
pub const DEFAULT_BAUD: u32 = 38_400;

/// The `profile` of every recording of this crate.
pub const PROFILE: &str = "serial";

const TOOL: &str = concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"));

/// What to record, and where to.
#[derive(Clone, Debug)]
pub struct Config {
    /// The path of the port, such as `/dev/cu.usbserial-0001`.
    pub device: String,
    /// The speed in baud. On macOS only, `0` leaves the speed as the system has
    /// it: a virtual port there takes none.
    pub baud: u32,
    /// True for a port that sends lines of text, such as NMEA. A read that is
    /// valid UTF-8 is then stored as text, and no GDL 90 is counted.
    pub text: bool,
    /// The recording file. It must not exist.
    pub out_path: PathBuf,
    /// How long to record. `None` for no limit.
    pub max_duration: Option<Duration>,
    /// What to show on the screen.
    pub status: StatusMode,
}

impl Config {
    /// A config with the speed [`DEFAULT_BAUD`], bytes and not text, no time
    /// limit, and the status on standard error.
    pub fn new(device: impl Into<String>, out_path: impl Into<PathBuf>) -> Config {
        Config {
            device: device.into(),
            baud: DEFAULT_BAUD,
            text: false,
            out_path: out_path.into(),
            max_duration: None,
            status: StatusMode::Stderr,
        }
    }

    /// The `src` label of the events: `serial:` and the device as given.
    pub fn source_label(&self) -> String {
        format!("serial:{}", self.device)
    }

    fn session_config(&self) -> SessionConfig {
        let label = self.source_label();
        let mut session = SessionConfig::new(&self.out_path, TOOL, PROFILE);
        session.gdl90_sources = if self.text {
            Vec::new()
        } else {
            vec![label.clone()]
        };
        session.sources = vec![label];
        session.meta = BTreeMap::from([("framing".to_owned(), "8N1".to_owned())]);
        if self.baud != 0 {
            session
                .meta
                .insert("baud".to_owned(), self.baud.to_string());
        }
        session.max_duration = self.max_duration;
        session.status = self.status;
        session
    }
}

/// Records what the port sends, until `stop` is set, the time limit is reached,
/// or the file cannot be written.
///
/// The port is opened first: if that fails, no file is made. When the port
/// fails later, the recording goes on and the port is opened again each 2 s.
///
/// `stop` ends the recording from outside, for example after Ctrl-C.
pub fn record(config: &Config, stop: Option<&StopFlag>) -> io::Result<Summary> {
    let port = reading::open(&config.device, config.baud)?;
    let (mut session, sink, session_stop) = Session::create(config.session_config())?;
    let reader = reading::Reader {
        device: config.device.clone(),
        baud: config.baud,
        text: config.text,
        label: config.source_label(),
        sink,
        stop: session_stop,
        outside: stop.cloned(),
    };
    let reader = thread::Builder::new()
        .name("serial reader".to_owned())
        .spawn(move || reader.run(port))?;
    let ran = session.run();
    // Joined also after an error, so that the port is closed on return.
    let read = reader.join();
    ran?;
    let reason = session.ended_by().map_or("ended", RunEnd::reason);
    let summary = session.finish(reason)?;
    // Only after the footer: what was read is worth keeping.
    read.map_err(|_| io::Error::other("the thread that reads the port failed"))?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_config() {
        let config = Config::new("/dev/x", "a.jsonl");
        assert_eq!(config.baud, 38_400);
        assert!(!config.text);
        assert_eq!(config.max_duration, None);
        assert_eq!(config.status, StatusMode::Stderr);
        assert_eq!(config.source_label(), "serial:/dev/x");
    }

    #[test]
    fn bytes_are_counted_as_gdl90() {
        let session = Config::new("/dev/x", "a.jsonl").session_config();
        assert_eq!(session.profile, "serial");
        assert_eq!(session.tool, "adsb-serial-recorder 0.1.0");
        assert_eq!(session.sources, ["serial:/dev/x"]);
        assert_eq!(session.gdl90_sources, ["serial:/dev/x"]);
        assert_eq!(session.meta["baud"], "38400");
        assert_eq!(session.meta["framing"], "8N1");
    }

    #[test]
    fn text_is_not_counted_as_gdl90() {
        let mut config = Config::new("/dev/x", "a.jsonl");
        config.text = true;
        config.baud = 0;
        config.max_duration = Some(Duration::from_secs(9));
        let session = config.session_config();
        assert_eq!(session.sources, ["serial:/dev/x"]);
        assert!(session.gdl90_sources.is_empty());
        assert!(!session.meta.contains_key("baud"));
        assert_eq!(session.max_duration, Some(Duration::from_secs(9)));
    }
}
