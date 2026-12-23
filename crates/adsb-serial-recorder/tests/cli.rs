//! The command itself: what it prints, its exit status, and its end by Ctrl-C.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

/// A folder of its own, removed at the end of the test.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "adsbrec-serial-cli-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn files(&self) -> Vec<PathBuf> {
        fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn command(folder: &Folder) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_adsbrec-serial"));
    command.current_dir(&folder.0);
    command
}

fn run(folder: &Folder, args: &[&str]) -> Output {
    command(folder).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn help_and_version() {
    let folder = Folder::new();
    let help = run(&folder, &["--help"]);
    assert_eq!(help.status.code(), Some(0));
    let help = text(&help.stdout);
    assert!(help.contains("It only reads"), "{help}");
    assert!(help.contains("Bluetooth serial device"), "{help}");
    assert!(help.lines().all(|line| line.len() < 80), "{help}");

    let version = run(&folder, &["--version"]);
    assert_eq!(version.status.code(), Some(0));
    assert_eq!(text(&version.stdout), "adsbrec-serial 0.1.0\n");
}

#[test]
fn wrong_arguments_give_status_2_and_one_line() {
    let folder = Folder::new();
    for args in [&[][..], &["--nonsense"], &["/dev/x", "--baud", "fast"]] {
        let output = run(&folder, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
        let error = text(&output.stderr);
        assert!(error.starts_with("adsbrec-serial: "), "{error}");
        assert_eq!(error.lines().count(), 1, "{error}");
    }
    assert!(folder.files().is_empty());
}

#[test]
fn a_port_that_does_not_exist_gives_status_1_and_one_line() {
    let folder = Folder::new();
    let output = run(&folder, &["/dev/adsbrec-no-such-port"]);
    assert_eq!(output.status.code(), Some(1));
    let error = text(&output.stderr);
    assert!(error.contains("/dev/adsbrec-no-such-port"), "{error}");
    assert!(error.contains("--list"), "{error}");
    assert_eq!(error.lines().count(), 1, "{error}");
    assert!(folder.files().is_empty());
}

#[cfg(unix)]
mod signals {
    use std::fs::File;
    use std::io::{BufReader, Write};
    use std::process::{Child, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use adsb_recorder_core::reader::RecordingReader;
    use adsb_recorder_core::record::Record;
    use serialport::{SerialPort, TTYPort};

    use super::*;

    const PTY_BAUD: &str = if cfg!(target_os = "macos") {
        "0"
    } else {
        "38400"
    };

    /// The command, ended by its process id if the test fails.
    struct Running(Child);

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "no sign of {what}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn ctrl_c_ends_a_recording_with_its_footer() {
        let folder = Folder::new();
        let (mut master, slave) = TTYPort::pair().unwrap();
        let device = slave.name().unwrap();
        let child = command(&folder)
            // The time limit ends it even if the signal does not.
            .args([&device, "--baud", PTY_BAUD, "--seconds", "60", "--quiet"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut running = Running(child);
        // The file is made after the port is open and Ctrl-C is caught.
        wait_until("the file", || !folder.files().is_empty());
        let file = folder.files().remove(0);
        let name = file.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.starts_with("adsb-serial-"), "{name}");
        assert!(name.ends_with("Z.jsonl"), "{name}");

        let records = || -> Vec<Record> {
            match RecordingReader::new(BufReader::new(File::open(&file).unwrap())) {
                Ok(reader) => reader.filter_map(Result::ok).collect(),
                Err(_) => Vec::new(),
            }
        };
        master.write_all(b"data").unwrap();
        wait_until("the data", || {
            records().iter().any(|r| matches!(r, Record::Event(_)))
        });

        let sent = Command::new("kill")
            .args(["-INT", &running.0.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let mut status = None;
        wait_until("the end", || {
            status = running.0.try_wait().unwrap();
            status.is_some()
        });
        assert_eq!(status.unwrap().code(), Some(0));
        let mut error = String::new();
        std::io::Read::read_to_string(&mut running.0.stderr.take().unwrap(), &mut error).unwrap();
        assert_eq!(error, "");
        let records = records();
        let Some(Record::Footer(footer)) = records.last() else {
            panic!("no footer: {records:?}");
        };
        assert_eq!(footer.reason, "stopped by the user");
        assert_eq!(footer.bytes, 4);
    }
}
