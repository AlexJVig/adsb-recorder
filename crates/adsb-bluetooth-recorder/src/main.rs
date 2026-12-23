//! The command `adsbrec-bluetooth`.
//!
//! **Not tried on a real receiver, and not run against a radio at all.**
//!
//! [`Session::run`] blocks the main thread, and writes the file there. The
//! Bluetooth work is asynchronous: it runs in a small tokio runtime of one
//! thread. The device is found and connected first, with that runtime on the
//! main thread, so that no file is made when this fails. Then the runtime moves
//! to a thread of its own, which records until the stop flag is set.

use std::io::{self, Write};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use adsb_bluetooth_recorder::args::{self, Command, HELP, RecordArgs};
use adsb_bluetooth_recorder::radio::Radio;
use adsb_bluetooth_recorder::record::{note_found, session_config};
use adsb_bluetooth_recorder::text::{name_text, printable, scan_line};
use adsb_recorder_core::clock::unix_ms_now;
use adsb_recorder_core::session::{RunEnd, Session, install_ctrl_c};
use tokio::runtime::{Builder, Runtime};

const NAME: &str = "adsbrec-bluetooth";

fn main() -> ExitCode {
    let command = match args::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(error) => {
            tell(&format!("{error} (see --help)"));
            return ExitCode::from(2);
        }
    };
    let done = match command {
        Command::Help => {
            out(HELP.trim_end());
            Ok(())
        }
        Command::Version => {
            out(&format!("{NAME} {}", env!("CARGO_PKG_VERSION")));
            Ok(())
        }
        Command::Scan { seconds } => scan(seconds),
        Command::Record(args) => record(&args),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tell(&error);
            ExitCode::FAILURE
        }
    }
}

/// One line on standard output. A closed pipe, as with `| head`, is no error.
fn out(line: &str) {
    let _ = writeln!(io::stdout(), "{line}");
}

/// One line on standard error. Not to be used while the session runs.
fn tell(line: &str) {
    let _ = writeln!(io::stderr(), "{NAME}: {line}");
}

fn runtime() -> Result<Runtime, String> {
    Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start the Bluetooth runtime: {error}"))
}

fn scan(seconds: u64) -> Result<(), String> {
    let devices = runtime()?.block_on(async {
        let radio = Radio::open().await?;
        radio.scan(Duration::from_secs(seconds)).await
    })?;
    if devices.is_empty() {
        tell("no Bluetooth LE device was seen");
    }
    for device in &devices {
        out(&scan_line(device));
    }
    Ok(())
}

fn record(args: &RecordArgs) -> Result<(), String> {
    // Said now, not after the search. `Session::create` makes sure of it.
    if let Some(path) = args.out.as_ref().filter(|path| path.exists()) {
        return Err(format!(
            "{} exists, and nothing is written over",
            path.display()
        ));
    }
    let progress = |line: &str| {
        if !args.quiet {
            tell(line);
        }
    };
    let runtime = runtime()?;
    progress(&format!(
        "looking for \"{}\" (up to {} s)",
        printable(&args.device),
        args.scan_seconds
    ));
    let link = runtime.block_on(async {
        let radio = Radio::open().await?;
        radio
            .connect(&args.device, args.scan_seconds, &args.characteristics)
            .await
    })?;

    let config = session_config(args, unix_ms_now(), link.device(), link.chosen());
    let path = config.out_path.clone();
    let started = Session::create(config).and_then(|(session, sink, stop)| {
        install_ctrl_c(&stop)?;
        Ok((session, sink, stop))
    });
    let (mut session, sink, stop) = match started {
        Ok(started) => started,
        Err(error) => {
            runtime.block_on(link.close());
            return Err(error.to_string());
        }
    };
    note_found(&sink, link.services(), link.listed());
    progress(&format!(
        "connected to {}; recording into {}; stop with Ctrl-C",
        name_text(link.device()),
        path.display()
    ));
    let worker = thread::Builder::new()
        .name("bluetooth".to_owned())
        .spawn(move || runtime.block_on(link.record(sink, stop)))
        .map_err(|error| format!("cannot start the Bluetooth thread: {error}"))?;

    let written = match session.run() {
        Ok(()) => {
            let reason = session.ended_by().map_or("ended", RunEnd::reason);
            session.finish(reason).map(drop)
        }
        Err(error) => Err(error),
    };
    // The file is finished first: the thread may still be disconnecting.
    let worked = worker
        .join()
        .unwrap_or_else(|_| Err("the Bluetooth thread failed".to_owned()));
    written.map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    worked
}
