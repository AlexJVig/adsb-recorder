//! The command `adsbrec-wifi`.

use std::io::{self, Write};
use std::process::ExitCode;

use adsb_recorder_core::session::{StopFlag, install_ctrl_c};
use adsb_wifi_recorder::args::{self, Command};
use adsb_wifi_recorder::record;

/// The exit status for wrong arguments.
const WRONG_ARGUMENTS: u8 = 2;

fn main() -> ExitCode {
    let config = match args::parse(std::env::args_os().skip(1)) {
        Ok(Command::Record(config)) => config,
        Ok(Command::Help) => return show(args::HELP),
        Ok(Command::Version) => return show(&format!("{}\n", args::VERSION)),
        Err(problem) => return fail(WRONG_ARGUMENTS, &format!("{problem} (see --help)")),
    };
    // Here and not in the library: a process can do this one time only.
    let stop = StopFlag::new();
    if let Err(error) = install_ctrl_c(&stop) {
        return fail(1, &format!("cannot catch Ctrl-C: {error}"));
    }
    match record(config, Some(stop)) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => fail(1, &error.to_string()),
    }
}

fn show(text: &str) -> ExitCode {
    // `print!` would panic when the reader of a pipe has gone, as with `head`.
    let _ = io::stdout().write_all(text.as_bytes());
    ExitCode::SUCCESS
}

fn fail(status: u8, problem: &str) -> ExitCode {
    let _ = writeln!(io::stderr(), "adsbrec-wifi: {problem}");
    ExitCode::from(status)
}
