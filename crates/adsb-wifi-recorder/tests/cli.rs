//! The command itself, run as a child process: real sockets on the loopback,
//! real signals, the exit status and what goes to standard error.
//!
//! Every run has `--bind 127.0.0.1`: a command that listens on all addresses
//! can make the macOS firewall ask the owner of the screen.

mod common;

use std::io::Read;
use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use adsb_recorder_core::gdl90::encode_frame;
use common::{Folder, read_file, so_far};

/// The longest that a test waits for something that should happen.
const PATIENCE: Duration = Duration::from_secs(30);

/// The command, running. It is killed if a test fails, so that none stays
/// behind.
struct Running(Child);

impl Running {
    fn start(profile: &str, udp_port: u16, out: &Path, more: &[&str]) -> Running {
        let child = Command::new(env!("CARGO_BIN_EXE_adsbrec-wifi"))
            .args([profile, "--bind", "127.0.0.1", "--udp-port"])
            .arg(udp_port.to_string())
            .arg("--out")
            .arg(out)
            .args(more)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Running(child)
    }

    /// As Ctrl-C does, to this one process.
    #[cfg(unix)]
    fn interrupt(&self) {
        let status = Command::new("kill")
            .args(["-INT", &self.0.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// Waits for the command to end by itself. Gives its exit status and what
    /// it wrote to standard error. It writes nothing to standard output.
    fn end(mut self) -> (Option<i32>, String) {
        let mut status = None;
        wait_until("the command to end", || {
            status = self.0.try_wait().unwrap();
            status.is_some()
        });
        // Short texts, which fit in the pipes: read after the end.
        let (mut output, mut errors) = (String::new(), String::new());
        let stdout = self.0.stdout.take().unwrap();
        let stderr = self.0.stderr.take().unwrap();
        { stdout }.read_to_string(&mut output).unwrap();
        { stderr }.read_to_string(&mut errors).unwrap();
        assert_eq!(output, "");
        (status.unwrap().code(), errors)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < PATIENCE, "waited for {what} in vain");
        thread::sleep(Duration::from_millis(20));
    }
}

/// A UDP port that is free now, for the command to take. Another program could
/// take it in between: the chance is small, and it is accepted.
fn free_udp_port() -> u16 {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    socket.local_addr().unwrap().port()
}

/// Sends datagrams to the command.
fn sender(port: u16) -> impl Fn(&[u8]) + Send + 'static {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    move |datagram: &[u8]| {
        socket
            .send_to(datagram, (Ipv4Addr::LOCALHOST, port))
            .unwrap();
    }
}

/// GDL 90 frames, with every byte in them.
fn datagrams() -> Vec<Vec<u8>> {
    let every_byte: Vec<u8> = (0..=255).collect();
    vec![
        encode_frame(&[0x00, 0x81, 0x41, 0xdb, 0xd0, 0x08, 0x02]),
        encode_frame(&every_byte),
        encode_frame(&[0x14, 0x7e, 0x7d]),
    ]
}

/// Waits for the file, and sends to the command. The port is open and Ctrl-C
/// is caught by the time that the file is there.
fn send_when_ready(file: &Path, port: u16) -> Vec<Vec<u8>> {
    wait_until("the file", || file.exists());
    let datagrams = datagrams();
    let send = sender(port);
    for datagram in &datagrams {
        send(datagram);
    }
    datagrams
}

fn has_line(text: &str, line: &str) -> bool {
    text.lines().any(|each| each == line)
}

#[test]
fn the_time_limit_ends_the_command_with_status_0() {
    let folder = Folder::new();
    let file = folder.file();
    let port = free_udp_port();
    let running = Running::start("generic", port, &file, &["--seconds", "3"]);
    let datagrams = send_when_ready(&file, port);
    let (status, errors) = running.end();

    assert_eq!(status, Some(0), "{errors}");
    let recording = read_file(&file);
    assert_eq!(recording.received(&format!("udp:{port}")), datagrams);
    assert_eq!(recording.footer.reason, "time limit reached");
    let first = format!("recording to {} (Ctrl-C stops)", file.display());
    assert!(has_line(&errors, &first), "{errors}");
}

#[cfg(unix)]
#[test]
fn ctrl_c_ends_the_command_with_status_0_and_a_whole_file() {
    let folder = Folder::new();
    let file = folder.file();
    let port = free_udp_port();
    let running = Running::start("generic", port, &file, &[]);
    let datagrams = send_when_ready(&file, port);
    wait_until("the datagrams in the file", || {
        so_far(&file).0.len() == datagrams.len()
    });
    running.interrupt();
    let (status, errors) = running.end();

    assert_eq!(status, Some(0), "{errors}");
    let recording = read_file(&file);
    assert_eq!(recording.received(&format!("udp:{port}")), datagrams);
    assert_eq!(recording.footer.reason, "stopped by the user");
    // The summary at the end.
    assert!(errors.contains("\nfile: "), "{errors}");
}

#[test]
fn a_udp_port_in_use_is_status_1_one_line_and_no_file() {
    let holder = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = holder.local_addr().unwrap().port();
    let folder = Folder::new();
    let file = folder.file();
    let (status, errors) = Running::start("generic", port, &file, &[]).end();

    assert_eq!(status, Some(1), "{errors}");
    assert_eq!(errors.lines().count(), 1, "{errors}");
    let start = format!("adsbrec-wifi: cannot listen on UDP port {port}: it is in use");
    assert!(errors.starts_with(&start), "{errors}");
    assert!(!file.exists());
}

/// The proof that `--bind` reaches the socket, on which the other tests rely.
/// The address is reserved for documents, so no computer has it.
#[test]
fn an_address_that_is_not_this_computers_is_status_1_and_no_file() {
    let folder = Folder::new();
    let file = folder.file();
    let port = free_udp_port();
    // The last `--bind` counts.
    let more = ["--bind", "192.0.2.1"];
    let (status, errors) = Running::start("generic", port, &file, &more).end();

    assert_eq!(status, Some(1), "{errors}");
    assert_eq!(errors.lines().count(), 1, "{errors}");
    let start = format!("adsbrec-wifi: cannot listen on UDP port {port} of 192.0.2.1: ");
    assert!(errors.starts_with(&start), "{errors}");
    assert!(!file.exists());
}

/// Takes about 12 s: the command waits 8 s before it sends the switch, and it
/// has no option to make that shorter.
#[cfg(unix)]
#[test]
fn ctrl_c_puts_a_sentry_back_as_it_was() {
    use adsb_recorder_core::record::{Direction, Payload};
    use common::Sentry;

    const SWITCH: &str = "http:POST /settings/?action=set";
    const ON: &str = r#"{"publicGDL90": true}"#;
    const OFF: &str = r#"{"publicGDL90": false}"#;

    let sentry = Sentry::start(false, true);
    let folder = Folder::new();
    let file = folder.file();
    let port = free_udp_port();
    let http_port = sentry.sim.port.to_string();
    let more = ["--host", "127.0.0.1", "--http-port", &http_port];
    let running = Running::start("sentry", port, &file, &more);
    wait_until("the file", || file.exists());
    let stream = sentry.stream(sender(port));
    wait_until("the answer to the switch", || {
        so_far(&file)
            .0
            .iter()
            .any(|e| e.src == SWITCH && e.dir == Direction::In)
    });
    assert_eq!(sentry.sim.posted(), [ON]);
    running.interrupt();
    let (status, errors) = running.end();
    drop(stream);

    assert_eq!(status, Some(0), "{errors}");
    assert_eq!(sentry.sim.posted(), [ON, OFF]);
    let recording = read_file(&file);
    assert_eq!(recording.footer.reason, "stopped by the user");
    let events = recording.of(SWITCH);
    let [on, on_answer, off, off_answer] = events[..] else {
        panic!("{events:?}");
    };
    for (request, body) in [(on, ON), (off, OFF)] {
        assert_eq!(request.dir, Direction::Out);
        let Payload::Text(sent) = &request.payload else {
            panic!("{request:?}");
        };
        assert!(sent.starts_with("POST /settings/?action=set HTTP/1.1\r\n"));
        assert!(sent.ends_with(&format!("\r\n\r\n{body}")), "{sent}");
    }
    for answer in [on_answer, off_answer] {
        assert_eq!(answer.dir, Direction::In);
        assert!(
            answer
                .payload
                .as_bytes()
                .starts_with(b"HTTP/1.1 200 OK\r\n")
        );
    }
    let warning = "turning the Sentry's Compatibility Mode off again: do not press Ctrl-C";
    assert!(has_line(&errors, warning), "{errors}");
}

#[test]
fn quiet_writes_nothing_to_standard_error() {
    let folder = Folder::new();
    let file = folder.file();
    let port = free_udp_port();
    let more = ["--seconds", "1", "--quiet"];
    let (status, errors) = Running::start("generic", port, &file, &more).end();

    assert_eq!(status, Some(0), "{errors}");
    assert_eq!(errors, "");
    assert_eq!(read_file(&file).footer.reason, "time limit reached");
}
