//! Ctrl-C, tried with a real signal on a second process: this test binary,
//! started again as a child.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Lines};
use std::process::{ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use adsb_recorder_core::session::{StopFlag, install_ctrl_c};

const CHILD: &str = "ADSBREC_CTRL_C_CHILD";
const NAME: &str = "the_first_ctrl_c_sets_the_flag_and_the_second_exits_with_130";

#[test]
fn the_first_ctrl_c_sets_the_flag_and_the_second_exits_with_130() {
    if std::env::var_os(CHILD).is_some() {
        child();
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let interrupt = |pid: u32| {
        let status = Command::new("kill")
            .args(["-INT", &pid.to_string()])
            .status()
            .unwrap();
        assert!(status.success());
    };
    wait_for(&mut lines, "child:ready");
    interrupt(child.id());
    wait_for(&mut lines, "child:stopped");
    interrupt(child.id());
    assert_eq!(child.wait().unwrap().code(), Some(130));
}

fn wait_for(lines: &mut Lines<BufReader<ChildStdout>>, word: &str) {
    for line in lines {
        if line.unwrap().contains(word) {
            return;
        }
    }
    panic!("the child ended before it said {word}");
}

/// Never returns. It ends by itself after some seconds, so that a failed test
/// leaves no process behind.
fn child() -> ! {
    let stop = StopFlag::new();
    install_ctrl_c(&stop).unwrap();
    assert!(install_ctrl_c(&stop).is_err(), "only one time in a process");
    assert!(!stop.is_stopped());
    println!("child:ready");
    let started = Instant::now();
    while !stop.is_stopped() && started.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(stop.is_stopped());
    println!("child:stopped");
    thread::sleep(Duration::from_secs(10));
    std::process::exit(1);
}
