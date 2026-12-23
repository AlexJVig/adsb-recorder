//! The open port, and the thread that reads it.
//!
//! Nothing here writes to the port.

use std::io;
use std::thread;
use std::time::{Duration, Instant};

use adsb_recorder_core::record::{Direction, Level, Payload};
use adsb_recorder_core::session::{Sink, StopFlag};
use serialport::{DataBits, FlowControl, Parity, SerialPort, StopBits};

/// How long one read waits, so that the stop flag is seen soon.
const READ_TIMEOUT: Duration = Duration::from_millis(250);

/// From a failure of the port to a try to open it, and between two tries.
const RETRY: Duration = Duration::from_secs(2);

/// The longest sleep while waiting for the next try.
const RETRY_STEP: Duration = Duration::from_millis(50);

/// The most bytes of one read, and so of one event.
const BUFFER: usize = 4096;

/// Opens the port for the first time, with an error that a person can act on.
pub(crate) fn open(device: &str, baud: u32) -> io::Result<Box<dyn SerialPort>> {
    // On other systems 0 is a real setting, which hangs up the line.
    if baud == 0 && !cfg!(target_os = "macos") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a speed of 0 baud is for macOS only",
        ));
    }
    open_port(device, baud).map_err(|error| {
        let error = io::Error::from(error);
        let speed = if baud == 0 {
            String::new()
        } else {
            format!(" at {baud} baud")
        };
        io::Error::new(
            error.kind(),
            format!(
                "cannot open {device}{speed}: {error} \
                 (`adsbrec-serial --list` shows the serial ports)"
            ),
        )
    })
}

fn open_port(device: &str, baud: u32) -> serialport::Result<Box<dyn SerialPort>> {
    serialport::new(device, baud)
        .data_bits(DataBits::Eight)
        .parity(Parity::None)
        .stop_bits(StopBits::One)
        .flow_control(FlowControl::None)
        .timeout(READ_TIMEOUT)
        .open()
}

/// What the reading thread needs.
pub(crate) struct Reader {
    pub(crate) device: String,
    pub(crate) baud: u32,
    pub(crate) text: bool,
    pub(crate) label: String,
    pub(crate) sink: Sink,
    /// The flag of the session.
    pub(crate) stop: StopFlag,
    /// The flag of the caller.
    pub(crate) outside: Option<StopFlag>,
}

impl Reader {
    /// Reads until the recording is to end. A port that fails is opened again.
    pub(crate) fn run(self, mut port: Box<dyn SerialPort>) {
        while let Some(error) = self.read_until_failure(port.as_mut()) {
            self.sink.alert(
                Some(&self.label),
                format!("the port failed: {error}. A new try to open it each 2 s."),
            );
            // Closed before the next try: the system can then give a device
            // that comes back the same name.
            drop(port);
            let Some(reopened) = self.open_again() else {
                return;
            };
            self.sink
                .note(Level::Info, Some(&self.label), "the port is open again");
            port = reopened;
        }
    }

    /// True when the recording is to end. The caller's stop is passed on to the
    /// session here, because the session watches only its own flag.
    fn stopping(&self) -> bool {
        if self.outside.as_ref().is_some_and(StopFlag::is_stopped) {
            self.stop.stop();
        }
        self.stop.is_stopped()
    }

    /// Gives each read to the session. Returns the error of the port, or `None`
    /// when the recording is to end.
    fn read_until_failure(&self, port: &mut dyn SerialPort) -> Option<io::Error> {
        let mut buffer = [0; BUFFER];
        while !self.stopping() {
            match port.read(&mut buffer) {
                // A port with nothing to give times out. A read of nothing means
                // that the device is gone, and it would return at once for ever.
                Ok(0) => {
                    return Some(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the device is gone",
                    ));
                }
                Ok(length) => self.give(&buffer[..length]),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Some(error),
            }
        }
        None
    }

    fn give(&self, bytes: &[u8]) {
        let payload = if self.text {
            Payload::text_or_bytes(bytes.to_vec())
        } else {
            Payload::Bytes(bytes.to_vec())
        };
        self.sink.event(&self.label, Direction::In, None, payload);
    }

    /// Tries to open the port each 2 s. `None` when the recording is to end
    /// before that works.
    fn open_again(&self) -> Option<Box<dyn SerialPort>> {
        loop {
            let next = Instant::now() + RETRY;
            while Instant::now() < next {
                if self.stopping() {
                    return None;
                }
                thread::sleep(RETRY_STEP);
            }
            // A failed try says nothing new: the alert was given.
            if let Ok(port) = open_port(&self.device, self.baud) {
                return Some(port);
            }
        }
    }
}
