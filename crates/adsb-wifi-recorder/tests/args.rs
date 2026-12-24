//! The command line, and the command itself where it needs no network.

use std::path::PathBuf;
use std::process::{Command as Process, Output};
use std::time::Duration;

use adsb_recorder_core::session::StatusMode;
use adsb_wifi_recorder::args::{Command, HELP, VERSION, parse};
use adsb_wifi_recorder::{Config, Profile};

fn config(args: &[&str]) -> Config {
    match parse(args) {
        Ok(Command::Record(config)) => config,
        other => panic!("{args:?} gave {other:?}"),
    }
}

fn problem(args: &[&str]) -> String {
    match parse(args) {
        Err(problem) => {
            assert!(!problem.contains('\n'), "one line: {problem}");
            problem
        }
        other => panic!("{args:?} gave {other:?}"),
    }
}

#[test]
fn a_profile_alone_has_its_defaults() {
    for (name, profile) in [
        ("stratux", Profile::Stratux),
        ("sentry", Profile::Sentry),
        ("generic", Profile::Generic),
    ] {
        let config = config(&[name]);
        assert_eq!(config, Config::new(profile));
        assert_eq!((config.udp_port, config.http_port), (4000, 80));
        assert_eq!(config.bind.to_string(), "0.0.0.0");
        assert_eq!(config.host, None);
        assert_eq!(config.out, None);
        assert_eq!(config.time_limit, None);
        assert_eq!(config.status, StatusMode::Stderr);
        assert!(!config.no_switch && !config.keep_mode);
        assert_eq!(config.sentry_wait, Duration::from_secs(8));
        assert_eq!(config.hint_after, Duration::from_secs(10));
        assert_eq!(config.ws_silence, Duration::from_secs(15));
    }
}

#[test]
fn each_option_is_read() {
    let all = config(&[
        "--host",
        "10.0.0.7",
        "--http-port=8080",
        "sentry",
        "--udp-port",
        "4001",
        "--bind",
        "127.0.0.1",
        "--out",
        "a file.jsonl",
        "--seconds",
        "90",
        "--no-switch",
        "--keep-mode",
        "--quiet",
    ]);
    assert_eq!(all.profile, Profile::Sentry);
    assert_eq!(all.host.unwrap().to_string(), "10.0.0.7");
    assert_eq!((all.http_port, all.udp_port), (8080, 4001));
    assert_eq!(all.bind.to_string(), "127.0.0.1");
    assert_eq!(all.out, Some(PathBuf::from("a file.jsonl")));
    assert_eq!(all.time_limit, Some(Duration::from_secs(90)));
    assert_eq!(all.status, StatusMode::Quiet);
    assert!(all.no_switch && all.keep_mode);
    assert_eq!(
        config(&["stratux", "--host", "::1"])
            .host
            .unwrap()
            .to_string(),
        "::1"
    );
    assert_eq!(config(&["generic", "--udp-port=5000"]).udp_port, 5000);
    // Also for the profile that only listens.
    assert_eq!(config(&["generic", "--bind=::1"]).bind.to_string(), "::1");
}

#[test]
fn wrong_arguments_say_what_is_wrong() {
    assert!(problem(&[]).contains("which receiver"));
    assert!(problem(&["--quiet"]).contains("which receiver"));
    assert!(problem(&["foreflight"]).contains("foreflight"));
    assert!(problem(&["stratux", "sentry"]).contains("sentry"));
    assert!(problem(&["stratux", "--nope"]).contains("--nope"));
    assert!(problem(&["stratux", "-x"]).contains("-x"));
    assert!(problem(&["stratux", "--quiet=yes"]).contains("--quiet"));
    for option in [
        "--host",
        "--http-port",
        "--udp-port",
        "--bind",
        "--out",
        "--seconds",
    ] {
        assert!(problem(&["stratux", option]).contains(option));
    }
    for host in ["stratux.local", "192.168.10", "192.168.10.1:80", ""] {
        assert!(problem(&["stratux", "--host", host]).contains("IP address"));
        assert!(problem(&["stratux", "--bind", host]).contains("IP address"));
    }
    for port in ["0", "65536", "-1", "http", ""] {
        assert!(problem(&["stratux", "--udp-port", port]).contains("port"));
        assert!(problem(&["stratux", "--http-port", port]).contains("port"));
    }
    for seconds in ["0", "-5", "1.5", "1m", ""] {
        assert!(problem(&["stratux", "--seconds", seconds]).contains("seconds"));
    }
    assert!(problem(&["stratux", "--out", ""]).contains("--out"));
    assert!(problem(&["generic", "--host", "10.0.0.1"]).contains("generic"));
    assert!(problem(&["generic", "--http-port", "81"]).contains("generic"));
}

#[test]
fn help_and_version_need_no_profile() {
    for args in [&["--help"][..], &["-h"], &["stratux", "--help", "--nope"]] {
        assert_eq!(parse(args), Ok(Command::Help));
    }
    for args in [&["--version"][..], &["-V"]] {
        assert_eq!(parse(args), Ok(Command::Version));
    }
}

fn run(args: &[&str]) -> Output {
    // Only arguments that open no port: a test must not listen on 0.0.0.0.
    Process::new(env!("CARGO_BIN_EXE_adsbrec-wifi"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn the_command_exits_and_writes_as_it_should() {
    let help = run(&["--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert_eq!(String::from_utf8(help.stdout).unwrap(), HELP);
    assert!(help.stderr.is_empty());
    for word in [
        "stratux",
        "sentry",
        "generic",
        "publicGDL90",
        "Sends: nothing",
    ] {
        assert!(HELP.contains(word), "{word}");
    }
    assert!(HELP.lines().all(|line| line.chars().count() <= 80));

    let version = run(&["--version"]);
    assert_eq!(version.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(version.stdout).unwrap(),
        format!("{VERSION}\n")
    );

    let wrong = run(&["stratux", "--udp-port", "zero"]);
    assert_eq!(wrong.status.code(), Some(2));
    assert!(wrong.stdout.is_empty());
    let text = String::from_utf8(wrong.stderr).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.starts_with("adsbrec-wifi: --udp-port needs"), "{text}");
}
