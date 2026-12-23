//! The command `adsbrec-serial`. See `--help`.

mod args;

use std::io::{self, Write};
use std::process::ExitCode;

use adsb_recorder_core::clock::unix_ms_now;
use adsb_recorder_core::session::{StopFlag, install_ctrl_c};
use adsb_serial_recorder::{list_ports, record};

use crate::args::Command;

fn main() -> ExitCode {
    let command = match args::parse(lexopt::Parser::from_env()) {
        Ok(command) => command,
        Err(error) => return fail(2, &format!("{error} (see --help)")),
    };
    match run(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(1, &error.to_string()),
    }
}

fn run(command: Command) -> io::Result<()> {
    match command {
        Command::Help => show(args::HELP),
        Command::Version => show(concat!("adsbrec-serial ", env!("CARGO_PKG_VERSION"))),
        Command::List => {
            let ports = list_ports()?;
            if ports.is_empty() {
                say("adsbrec-serial: the system knows no serial port");
            }
            ports.iter().try_for_each(|port| show(port))
        }
        Command::Record(options) => {
            // Here and not in the library: a process can do it only one time.
            let stop = StopFlag::new();
            install_ctrl_c(&stop)?;
            record(&options.config(unix_ms_now()), Some(&stop))?;
            Ok(())
        }
    }
}

/// Writes to standard output. A reader that has gone away, such as `head`, is
/// no error.
fn show(text: &str) -> io::Result<()> {
    match writeln!(io::stdout(), "{text}") {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

/// Writes to standard error. `eprintln!` would panic when it is gone.
fn say(text: &str) {
    let _ = writeln!(io::stderr(), "{text}");
}

fn fail(status: u8, message: &str) -> ExitCode {
    say(&format!("adsbrec-serial: {message}"));
    ExitCode::from(status)
}
