//! Reading the arguments of the command.

use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use adsb_recorder_core::clock::default_file_name;
use adsb_recorder_core::session::StatusMode;
use adsb_serial_recorder::{Config, DEFAULT_BAUD, PROFILE};

/// The text of `--help`.
pub(crate) const HELP: &str = "\
adsbrec-serial records what an ADS-B receiver sends over a serial port.
It only reads: it sends nothing to the device.

Usage:
  adsbrec-serial <device> [--baud <n>] [--text] [--out <file>]
                 [--seconds <n>] [--quiet]
  adsbrec-serial --list
  adsbrec-serial --help | --version

  <device>       The port, such as /dev/cu.usbserial-0001 or /dev/ttyUSB0
  --list         List the serial ports that the system knows. No recording
  --baud <n>     The speed, 38400 if not given. Always 8 data bits, no parity,
                 1 stop bit. On macOS, 0 leaves the speed as it is, for a
                 virtual port
  --text         For a port that sends lines of text, such as NMEA
  --out <file>   The recording. If not given, a file
                 adsb-serial-<date>-<time>Z.jsonl in the current folder.
                 A file that exists is never written over
  --seconds <n>  Stop after this time
  --quiet        Show no status
  --help         Show this help
  --version      Show the version

Ctrl-C stops a recording.
A classic Bluetooth serial device shows as a serial port on macOS: pair it,
then give the name that --list shows. On macOS, take the /dev/cu. name.
A recording holds the receiver's position and the aircraft near it: treat it
as personal data.";

/// What the command is asked to do.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    Version,
    List,
    Record(Options),
}

/// The arguments of a recording.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Options {
    pub(crate) device: String,
    pub(crate) baud: u32,
    pub(crate) text: bool,
    pub(crate) out: Option<PathBuf>,
    pub(crate) seconds: Option<u64>,
    pub(crate) quiet: bool,
}

impl Options {
    /// The config of the recording. `now_ms` is for the default file name.
    pub(crate) fn config(self, now_ms: u64) -> Config {
        let out = self
            .out
            .unwrap_or_else(|| default_file_name(PROFILE, now_ms).into());
        let mut config = Config::new(self.device, out);
        config.baud = self.baud;
        config.text = self.text;
        config.max_duration = self.seconds.map(Duration::from_secs);
        if self.quiet {
            config.status = StatusMode::Quiet;
        }
        config
    }
}

/// Reads the arguments. `--help` and `--version` win over what comes after.
pub(crate) fn parse(mut parser: lexopt::Parser) -> Result<Command, lexopt::Error> {
    use lexopt::prelude::*;

    let mut list = false;
    let mut device = None;
    let mut baud = None;
    let mut text = false;
    let mut out = None;
    let mut seconds = None;
    let mut quiet = false;
    while let Some(arg) = parser.next()? {
        match arg {
            Long("help") => return Ok(Command::Help),
            Long("version") => return Ok(Command::Version),
            Long("list") => list = true,
            Long("baud") => baud = Some(number::<u32>(&mut parser, "--baud")?),
            Long("text") => text = true,
            Long("out") => out = Some(PathBuf::from(parser.value()?)),
            Long("seconds") => seconds = Some(number::<u64>(&mut parser, "--seconds")?),
            Long("quiet") => quiet = true,
            Value(value) if device.is_none() => device = Some(value.string()?),
            _ => return Err(arg.unexpected()),
        }
    }
    if list {
        let alone = device.is_none()
            && baud.is_none()
            && !text
            && out.is_none()
            && seconds.is_none()
            && !quiet;
        return if alone {
            Ok(Command::List)
        } else {
            Err("--list takes no device and no other option".into())
        };
    }
    let Some(device) = device else {
        return Err("no device: give one, or --list".into());
    };
    if baud == Some(0) && !cfg!(target_os = "macos") {
        return Err("--baud must be more than 0".into());
    }
    if seconds == Some(0) {
        return Err("--seconds must be more than 0".into());
    }
    Ok(Command::Record(Options {
        device,
        baud: baud.unwrap_or(DEFAULT_BAUD),
        text,
        out,
        seconds,
        quiet,
    }))
}

/// The value of an option that takes a whole number.
fn number<T: FromStr>(parser: &mut lexopt::Parser, option: &str) -> Result<T, lexopt::Error> {
    let value = parser.value()?;
    value
        .to_str()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| format!("{option} needs a whole number, not {value:?}").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(args: &[&str]) -> Result<Command, String> {
        parse(lexopt::Parser::from_args(args)).map_err(|error| error.to_string())
    }

    fn options(args: &[&str]) -> Options {
        match read(args) {
            Ok(Command::Record(options)) => options,
            other => panic!("{args:?} gave {other:?}"),
        }
    }

    fn plain() -> Options {
        Options {
            device: "/dev/x".to_owned(),
            baud: 38_400,
            text: false,
            out: None,
            seconds: None,
            quiet: false,
        }
    }

    #[test]
    fn a_device_alone() {
        assert_eq!(options(&["/dev/x"]), plain());
    }

    #[test]
    fn each_option() {
        let with = |args: &[&str]| options(&[&["/dev/x"], args].concat());
        assert_eq!(with(&["--baud", "9600"]).baud, 9600);
        assert_eq!(with(&["--baud=115200"]).baud, 115_200);
        assert!(with(&["--text"]).text);
        assert_eq!(with(&["--out", "a.jsonl"]).out, Some("a.jsonl".into()));
        assert_eq!(with(&["--seconds", "60"]).seconds, Some(60));
        assert!(with(&["--quiet"]).quiet);
        // The device can also come last.
        assert_eq!(options(&["--text", "/dev/x"]).device, "/dev/x");
    }

    #[test]
    fn help_version_and_list() {
        assert_eq!(read(&["--help"]), Ok(Command::Help));
        assert_eq!(read(&["/dev/x", "--help", "--nonsense"]), Ok(Command::Help));
        assert_eq!(read(&["--version"]), Ok(Command::Version));
        assert_eq!(read(&["--list"]), Ok(Command::List));
        for extra in [
            &["/dev/x"][..],
            &["--baud", "9600"],
            &["--text"],
            &["--out", "a"],
            &["--seconds", "1"],
            &["--quiet"],
        ] {
            let args = [&["--list"], extra].concat();
            assert!(read(&args).unwrap_err().contains("--list"), "{args:?}");
        }
    }

    #[test]
    fn wrong_arguments() {
        for (args, part) in [
            (&[][..], "no device"),
            (&["--text"], "no device"),
            (&["/dev/x", "/dev/y"], "/dev/y"),
            (&["/dev/x", "--nonsense"], "--nonsense"),
            (&["/dev/x", "-b"], "-b"),
            (&["/dev/x", "--text=yes"], "--text"),
            (&["/dev/x", "--baud"], "--baud"),
            (&["/dev/x", "--baud", "fast"], "--baud needs a whole number"),
            (&["/dev/x", "--baud", "-1"], "--baud needs a whole number"),
            (&["/dev/x", "--baud", "5000000000"], "--baud needs"),
            (&["/dev/x", "--seconds", "1.5"], "--seconds needs"),
            (&["/dev/x", "--seconds", "0"], "more than 0"),
            (&["/dev/x", "--out"], "--out"),
        ] {
            let error = read(args).unwrap_err();
            assert!(error.contains(part), "{args:?}: {error}");
        }
    }

    #[test]
    fn a_speed_of_zero_is_for_macos_only() {
        let result = read(&["/dev/x", "--baud", "0"]);
        if cfg!(target_os = "macos") {
            assert_eq!(options(&["/dev/x", "--baud", "0"]).baud, 0);
        } else {
            assert!(result.unwrap_err().contains("more than 0"));
        }
    }

    #[test]
    fn the_config_of_the_options() {
        let config = plain().config(1_798_049_045_123);
        assert_eq!(
            config.out_path,
            PathBuf::from("adsb-serial-20261223-180405Z.jsonl")
        );
        assert_eq!(config.status, StatusMode::Stderr);
        assert_eq!(config.max_duration, None);

        let all = Options {
            baud: 4800,
            text: true,
            out: Some("a.jsonl".into()),
            seconds: Some(5),
            quiet: true,
            ..plain()
        };
        let config = all.config(0);
        assert_eq!(config.device, "/dev/x");
        assert_eq!(config.baud, 4800);
        assert!(config.text);
        assert_eq!(config.out_path, PathBuf::from("a.jsonl"));
        assert_eq!(config.max_duration, Some(Duration::from_secs(5)));
        assert_eq!(config.status, StatusMode::Quiet);
    }
}
