//! The command line of `adsbrec-wifi`.

use std::ffi::OsString;
use std::num::{NonZeroU16, NonZeroU64};
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use adsb_recorder_core::session::StatusMode;
use lexopt::Parser;
use lexopt::prelude::{Long, Short, Value};

use crate::{Config, Profile};

/// The text of `--version`.
pub const VERSION: &str = concat!("adsbrec-wifi ", env!("CARGO_PKG_VERSION"));

/// The text of `--help`.
pub const HELP: &str = r#"adsbrec-wifi records what an ADS-B receiver sends over Wi-Fi, byte for byte,
into one file. Join the receiver's Wi-Fi network first.

Usage: adsbrec-wifi <stratux|sentry|generic> [options]

Profiles:
  stratux  A Stratux, at 192.168.10.1.
           Reads: UDP port 4000, the WebSockets /traffic and /status, and one
           time at the start /getStatus, /getSituation and /getTowers.
           Sends: only the requests for these. It changes nothing.

  sentry   A Sentry, at 192.168.4.1.
           Reads: UDP port 4000, the WebSockets / and /stats, and one time at
           the start /?action=get and /settings/?action=get.
           Sends: the requests for these, and ONE CHANGE. If after 8 seconds
           there is UDP data but no standard GDL 90 heartbeat, it turns on the
           Sentry's "Compatibility Mode" (POST /settings/?action=set with
           {"publicGDL90": true}), again each time the heartbeat is lost. When
           the recording stops it turns the mode off again. --no-switch
           prevents this change.

  generic  Any receiver that sends to UDP port 4000.
           Reads: UDP only.
           Sends: nothing.

Options:
  --host <ip>      The receiver's address (stratux, sentry)
  --http-port <n>  Its port for HTTP and WebSocket, default 80 (stratux, sentry)
  --udp-port <n>   The UDP port to listen on, default 4000
  --bind <ip>      The local address to listen on for UDP, default 0.0.0.0
  --out <file>     The file to make. It must not exist. Without it:
                   adsb-<profile>-<date>-<time>Z.jsonl in this folder
  --seconds <n>    Stop after this many seconds. Without it: at Ctrl-C
  --no-switch      sentry: never send the change
  --keep-mode      sentry: do not turn the mode off again at the end
  --quiet          Show nothing on the screen
  -h, --help       Show this text
  -V, --version    Show the version

A recording holds the receiver's position and the aircraft near it.
"#;

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Make a recording.
    Record(Config),
    /// Show [`HELP`].
    Help,
    /// Show [`VERSION`].
    Version,
}

/// Reads the arguments that come after the name of the command. The error is
/// one line for a person.
pub fn parse<I>(args: I) -> Result<Command, String>
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    let mut parser = Parser::from_args(args);
    let mut profile = None;
    let mut host = None;
    let mut http_port = None;
    let mut udp_port = None;
    let mut bind = None;
    let mut out = None;
    let mut time_limit = None;
    let (mut no_switch, mut keep_mode, mut quiet) = (false, false, false);

    while let Some(arg) = parser.next().map_err(|error| error.to_string())? {
        match arg {
            Long("help") | Short('h') => return Ok(Command::Help),
            Long("version") | Short('V') => return Ok(Command::Version),
            Long("host") => host = Some(value(&mut parser, "--host", "an IP address")?),
            Long("http-port") => http_port = Some(port(&mut parser, "--http-port")?),
            Long("udp-port") => udp_port = Some(port(&mut parser, "--udp-port")?),
            Long("bind") => bind = Some(value(&mut parser, "--bind", "an IP address")?),
            Long("out") => {
                let file = parser.value().map_err(|error| error.to_string())?;
                if file.is_empty() {
                    return Err("--out needs a file name".to_owned());
                }
                out = Some(PathBuf::from(file));
            }
            Long("seconds") => {
                let what = "a whole number of seconds, 1 or more";
                let seconds: NonZeroU64 = value(&mut parser, "--seconds", what)?;
                time_limit = Some(Duration::from_secs(seconds.get()));
            }
            Long("no-switch") => no_switch = true,
            Long("keep-mode") => keep_mode = true,
            Long("quiet") => quiet = true,
            Value(name) if profile.is_none() => {
                let known = name.to_str().and_then(Profile::from_name);
                profile = Some(known.ok_or_else(|| {
                    format!("unknown receiver {name:?}: it is stratux, sentry or generic")
                })?);
            }
            _ => return Err(arg.unexpected().to_string()),
        }
    }

    let profile = profile.ok_or("which receiver? stratux, sentry or generic")?;
    if profile.table().host.is_none() && (host.is_some() || http_port.is_some()) {
        let name = profile.name();
        return Err(format!(
            "--host and --http-port have no use with the {name} profile: it only listens"
        ));
    }
    let mut config = Config::new(profile);
    config.host = host;
    config.http_port = http_port.unwrap_or(config.http_port);
    config.udp_port = udp_port.unwrap_or(config.udp_port);
    config.bind = bind.unwrap_or(config.bind);
    config.out = out;
    config.time_limit = time_limit;
    config.no_switch = no_switch;
    config.keep_mode = keep_mode;
    if quiet {
        config.status = StatusMode::Quiet;
    }
    Ok(Command::Record(config))
}

/// The value of the option that was just read.
fn value<T: FromStr>(parser: &mut Parser, option: &str, what: &str) -> Result<T, String> {
    let value = parser.value().map_err(|error| error.to_string())?;
    value
        .to_str()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| format!("{option} needs {what}, not {value:?}"))
}

fn port(parser: &mut Parser, option: &str) -> Result<u16, String> {
    let port: NonZeroU16 = value(parser, option, "a port from 1 to 65535")?;
    Ok(port.get())
}
