//! The command line. Nothing here needs a radio.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use lexopt::{Arg, Parser, ValueExt};
use uuid::Uuid;

use crate::text::parse_uuid;

/// How long `--scan` looks, unless `--seconds` says otherwise.
pub const DEFAULT_LIST_SECONDS: u64 = 10;

/// How long a recording looks for its device, unless `--scan-seconds` says
/// otherwise.
pub const DEFAULT_FIND_SECONDS: u64 = 15;

/// The text of `--help`.
pub const HELP: &str = "\
Records what an ADS-B receiver sends as Bluetooth LE notifications.
Not tried on a real receiver, and not run against a radio at all.

Usage:
  adsbrec-bluetooth --scan [--seconds <n>]
  adsbrec-bluetooth <name or id> [options]

  --scan                   List the devices in range, and record nothing.
                           One line each: name, id, signal, advertised services.
  <name or id>             The device to record: its exact id, else its exact
                           name, else its name ignoring case. Put a name with
                           spaces in quotes.

Options:
  --characteristic <uuid>  Subscribe to this characteristic only, not to all
                           that can notify. Can be given several times. The
                           full UUID, or the short form such as 180d.
  --out <file>             The recording file. It must not exist.
                           Default: adsb-bluetooth-<date>-<time>Z.jsonl
  --seconds <n>            Stop after n seconds. With --scan: how long to
                           scan (default 10). Without it, stop with Ctrl-C.
  --scan-seconds <n>       How long to look for the device (default 15).
  --quiet                  Show no status.
  --help                   Show this text.
  --version                Show the version.

On macOS, the id of a device is a UUID that macOS makes up for this Mac. It is
not the hardware address of the device, and another computer sees another id.
The terminal app needs the permission to use Bluetooth: System Settings,
Privacy & Security, Bluetooth.

Exit status: 0 after a recording that ended cleanly, or after a scan. 2 for
wrong arguments. 1 for every other error.
";

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Show [`HELP`].
    Help,
    /// Show the version.
    Version,
    /// List the devices in range.
    Scan {
        /// How long to scan.
        seconds: u64,
    },
    /// Record one device.
    Record(RecordArgs),
}

/// What a recording was asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordArgs {
    /// The name or id of the device.
    pub device: String,
    /// The characteristics to subscribe to. Empty for all that can notify.
    pub characteristics: Vec<Uuid>,
    /// The file to make. `None` for the default name.
    pub out: Option<PathBuf>,
    /// How long to record. `None` for no limit.
    pub seconds: Option<u64>,
    /// How long to look for the device.
    pub scan_seconds: u64,
    /// Show no status.
    pub quiet: bool,
}

/// Why the command line is wrong, as one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArgsError(String);

impl fmt::Display for ArgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArgsError {}

impl From<lexopt::Error> for ArgsError {
    fn from(error: lexopt::Error) -> ArgsError {
        ArgsError(error.to_string())
    }
}

fn wrong(text: impl Into<String>) -> ArgsError {
    ArgsError(text.into())
}

/// Reads the arguments, without the name of the program.
pub fn parse<I>(args: I) -> Result<Command, ArgsError>
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    let mut parser = Parser::from_args(args);
    let mut scan = false;
    let mut device = None;
    let mut characteristics = Vec::new();
    let mut out = None;
    let mut seconds = None;
    let mut scan_seconds = None;
    let mut quiet = false;
    while let Some(arg) = parser.next()? {
        match arg {
            Arg::Long("help") => return Ok(Command::Help),
            Arg::Long("version") => return Ok(Command::Version),
            Arg::Long("scan") => scan = true,
            Arg::Long("quiet") => quiet = true,
            Arg::Long("seconds") => seconds = Some(count(&mut parser, "--seconds")?),
            Arg::Long("scan-seconds") => {
                scan_seconds = Some(count(&mut parser, "--scan-seconds")?);
            }
            Arg::Long("characteristic") => {
                let text = parser.value()?.string()?;
                let uuid = parse_uuid(&text)
                    .ok_or_else(|| wrong(format!("--characteristic: not a UUID: {text:?}")))?;
                characteristics.push(uuid);
            }
            Arg::Long("out") => {
                let path = parser.value()?;
                if path.is_empty() {
                    return Err(wrong("--out needs a file name"));
                }
                out = Some(PathBuf::from(path));
            }
            Arg::Value(value) if device.is_none() => device = Some(value.string()?),
            other => return Err(other.unexpected().into()),
        }
    }
    if scan {
        let extra = [
            (device.is_some(), "a device name"),
            (!characteristics.is_empty(), "--characteristic"),
            (out.is_some(), "--out"),
            (scan_seconds.is_some(), "--scan-seconds"),
            (quiet, "--quiet"),
        ];
        if let Some((_, what)) = extra.iter().find(|(given, _)| *given) {
            return Err(wrong(format!("{what} does not go with --scan")));
        }
        return Ok(Command::Scan {
            seconds: seconds.unwrap_or(DEFAULT_LIST_SECONDS),
        });
    }
    match device {
        Some(device) if !device.is_empty() => Ok(Command::Record(RecordArgs {
            device,
            characteristics,
            out,
            seconds,
            scan_seconds: scan_seconds.unwrap_or(DEFAULT_FIND_SECONDS),
            quiet,
        })),
        _ => Err(wrong("give the name or id of a device, or --scan")),
    }
}

/// The value of an option that counts seconds.
fn count(parser: &mut Parser, option: &str) -> Result<u64, ArgsError> {
    let text = parser.value()?.string()?;
    match text.parse() {
        Ok(number) if number > 0 => Ok(number),
        _ => Err(wrong(format!(
            "{option} needs a whole number of 1 or more, not {text:?}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use btleplug::api::bleuuid::uuid_from_u16;

    use super::*;

    fn read(args: &[&str]) -> Result<Command, ArgsError> {
        parse(args.iter().copied())
    }

    fn record(args: &[&str]) -> RecordArgs {
        match read(args) {
            Ok(Command::Record(record)) => record,
            other => panic!("{args:?} gave {other:?}"),
        }
    }

    fn error(args: &[&str]) -> String {
        match read(args) {
            Err(error) => error.to_string(),
            Ok(command) => panic!("{args:?} gave {command:?}"),
        }
    }

    #[test]
    fn a_device_alone_gets_the_defaults() {
        assert_eq!(
            record(&["My Receiver"]),
            RecordArgs {
                device: "My Receiver".to_owned(),
                characteristics: Vec::new(),
                out: None,
                seconds: None,
                scan_seconds: 15,
                quiet: false,
            }
        );
    }

    #[test]
    fn every_option_of_a_recording() {
        let got = record(&[
            "--characteristic",
            "180d",
            "--out=a b.jsonl",
            "Sentry",
            "--seconds",
            "60",
            "--scan-seconds=3",
            "--characteristic=6e400003-b5a3-f393-e0a9-e50e24dcca9e",
            "--quiet",
        ]);
        assert_eq!(got.device, "Sentry");
        assert_eq!(
            got.characteristics,
            [
                uuid_from_u16(0x180d),
                Uuid::from_u128(0x6e400003_b5a3_f393_e0a9_e50e24dcca9e)
            ]
        );
        assert_eq!(got.out, Some(PathBuf::from("a b.jsonl")));
        assert_eq!(got.seconds, Some(60));
        assert_eq!(got.scan_seconds, 3);
        assert!(got.quiet);
    }

    #[test]
    fn a_device_that_starts_with_a_dash() {
        assert_eq!(record(&["--", "-odd-"]).device, "-odd-");
    }

    #[test]
    fn scan() {
        assert_eq!(read(&["--scan"]), Ok(Command::Scan { seconds: 10 }));
        assert_eq!(
            read(&["--scan", "--seconds", "4"]),
            Ok(Command::Scan { seconds: 4 })
        );
        assert_eq!(
            read(&["--seconds=4", "--scan"]),
            Ok(Command::Scan { seconds: 4 })
        );
    }

    #[test]
    fn scan_takes_nothing_else() {
        for (extra, what) in [
            (&["x"][..], "a device name"),
            (&["--characteristic", "180d"], "--characteristic"),
            (&["--out", "f"], "--out"),
            (&["--scan-seconds", "3"], "--scan-seconds"),
            (&["--quiet"], "--quiet"),
        ] {
            let mut args = vec!["--scan"];
            args.extend_from_slice(extra);
            assert_eq!(error(&args), format!("{what} does not go with --scan"));
        }
    }

    #[test]
    fn help_and_version() {
        assert_eq!(read(&["--help"]), Ok(Command::Help));
        assert_eq!(read(&["--version"]), Ok(Command::Version));
        assert_eq!(read(&["x", "--quiet", "--help"]), Ok(Command::Help));
        assert_eq!(read(&["--scan", "--version"]), Ok(Command::Version));
    }

    #[test]
    fn nothing_to_do() {
        let none = "give the name or id of a device, or --scan";
        assert_eq!(error(&[]), none);
        assert_eq!(error(&["--quiet"]), none);
        assert_eq!(error(&["--seconds", "5"]), none);
        assert_eq!(error(&[""]), none);
    }

    #[test]
    fn wrong_values() {
        for option in ["--seconds", "--scan-seconds"] {
            for value in ["0", "-1", "1.5", "ten", "", "99999999999999999999"] {
                let text = error(&["x", option, value]);
                assert!(
                    text.starts_with(&format!("{option} needs a whole number")),
                    "{text}"
                );
            }
            assert!(error(&["x", option]).contains("missing argument"));
        }
        assert_eq!(
            error(&["x", "--characteristic", "heart"]),
            "--characteristic: not a UUID: \"heart\""
        );
        assert!(error(&["x", "--characteristic"]).contains("missing argument"));
        assert!(error(&["x", "--out"]).contains("missing argument"));
        assert_eq!(error(&["x", "--out="]), "--out needs a file name");
    }

    #[test]
    fn unknown_arguments() {
        assert!(error(&["x", "--fast"]).contains("invalid option '--fast'"));
        assert!(error(&["-q", "x"]).contains("invalid option '-q'"));
        assert!(error(&["one", "two"]).contains("unexpected argument \"two\""));
        assert!(error(&["x", "--quiet=yes"]).contains("--quiet"));
        assert!(error(&["--scan=now"]).contains("--scan"));
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf_8() {
        use std::os::unix::ffi::OsStringExt;

        let odd = OsString::from_vec(vec![b'a', 0xff]);
        let error = parse([odd]).unwrap_err().to_string();
        assert!(error.contains("invalid unicode"), "{error}");
    }

    #[test]
    fn the_help_text_names_every_option() {
        for option in [
            "--scan",
            "--characteristic",
            "--out",
            "--seconds",
            "--scan-seconds",
            "--quiet",
            "--help",
            "--version",
        ] {
            assert!(HELP.contains(option), "{option}");
        }
        assert!(HELP.contains("not the hardware address"));
    }
}
