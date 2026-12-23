//! What goes into the recording file. Nothing here needs a radio.

use std::path::PathBuf;
use std::time::Duration;

use adsb_recorder_core::clock::default_file_name;
use adsb_recorder_core::record::{Direction, Level, Payload};
use adsb_recorder_core::session::{SessionConfig, Sink, StatusMode};
use btleplug::api::ValueNotification;

use crate::TOOL;
use crate::args::RecordArgs;
use crate::found::{CharacteristicInfo, Device, ServiceInfo};
use crate::text::{label, properties_text, status_names};

/// The profile of every recording of this crate.
pub const PROFILE: &str = "bluetooth";

/// The settings of a session that records `chosen` of `device`, started at
/// `unix_ms`.
///
/// No source is marked as GDL 90: nothing says what a device sends on which
/// characteristic. Each source has a short name for the status line, and the
/// silence alarm is off.
pub fn session_config(
    args: &RecordArgs,
    unix_ms: u64,
    device: &Device,
    chosen: &[CharacteristicInfo],
) -> SessionConfig {
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from(default_file_name(PROFILE, unix_ms)));
    let mut config = SessionConfig::new(out, TOOL, PROFILE);
    for info in chosen {
        let source = label(&info.service, &info.characteristic);
        if !config.sources.contains(&source) {
            config.sources.push(source);
        }
    }
    config.status_names = status_names(chosen);
    // Nothing says how often a characteristic sends, so one that rightly sends
    // seldom would raise the alarm again and again. A lost connection has an
    // alert of its own.
    config.silence_alarm = Duration::MAX;
    config.meta.insert("device".to_owned(), device.id.clone());
    if let Some(name) = &device.name {
        config.meta.insert("name".to_owned(), name.clone());
    }
    config.max_duration = args.seconds.map(Duration::from_secs);
    if args.quiet {
        config.status = StatusMode::Quiet;
    }
    config
}

/// Writes one note for each service and each characteristic of the device, so
/// that the file documents it.
pub fn note_found(sink: &Sink, services: &[ServiceInfo], listed: &[CharacteristicInfo]) {
    for service in services {
        let kind = if service.primary {
            "primary"
        } else {
            "secondary"
        };
        sink.note(
            Level::Info,
            None,
            format!("service {}, {kind}", service.uuid),
        );
    }
    for info in listed {
        sink.note(
            Level::Info,
            Some(&label(&info.service, &info.characteristic)),
            format!(
                "characteristic {} of service {}: {}",
                info.characteristic,
                info.service,
                properties_text(info.properties)
            ),
        );
    }
}

/// Records one notification from the device with the id `peer`, byte for byte.
///
/// The time of the event is the time of this call.
pub fn put_notification(sink: &Sink, peer: &str, notification: ValueNotification) {
    sink.event(
        &label(&notification.service_uuid, &notification.uuid),
        Direction::In,
        Some(peer.to_owned()),
        Payload::Bytes(notification.value),
    );
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs::File;
    use std::io::BufReader;
    use std::path::Path;

    use adsb_recorder_core::reader::RecordingReader;
    use adsb_recorder_core::record::{Header, Record};
    use adsb_recorder_core::session::Session;
    use btleplug::api::CharPropFlags;
    use btleplug::api::bleuuid::uuid_from_u16;

    use super::*;

    /// Makes a real session in a file of the temporary folder, gives its sink
    /// to `fill`, and reads the file back.
    pub(crate) fn recorded(
        name: &str,
        configure: impl FnOnce(PathBuf) -> SessionConfig,
        fill: impl FnOnce(&Sink),
    ) -> (Header, Vec<Record>) {
        let nanos = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let file = format!(
            "adsbrec-bluetooth-{name}-{}-{nanos}.jsonl",
            std::process::id()
        );
        let path = std::env::temp_dir().join(file);
        let mut config = configure(path.clone());
        config.status = StatusMode::Quiet;
        let (session, sink, _stop) = Session::create(config).unwrap();
        fill(&sink);
        drop(sink);
        session.finish("test").unwrap();
        let read = read(&path);
        std::fs::remove_file(&path).unwrap();
        read
    }

    fn read(path: &Path) -> (Header, Vec<Record>) {
        let reader = RecordingReader::new(BufReader::new(File::open(path).unwrap())).unwrap();
        let header = reader.header().clone();
        (header, reader.map(Result::unwrap).collect())
    }

    fn args(out: Option<PathBuf>) -> RecordArgs {
        RecordArgs {
            device: "Sentry".to_owned(),
            characteristics: Vec::new(),
            out,
            seconds: None,
            scan_seconds: 15,
            quiet: false,
        }
    }

    fn info(service: u16, characteristic: u16) -> CharacteristicInfo {
        CharacteristicInfo {
            service: uuid_from_u16(service),
            characteristic: uuid_from_u16(characteristic),
            properties: CharPropFlags::NOTIFY | CharPropFlags::READ,
        }
    }

    fn device() -> Device {
        Device {
            id: "ID-1".to_owned(),
            name: Some("Sentry".to_owned()),
            ..Device::default()
        }
    }

    const ONE: &str =
        "ble:0000ffe0-0000-1000-8000-00805f9b34fb/0000ffe1-0000-1000-8000-00805f9b34fb";
    const TWO: &str =
        "ble:0000180d-0000-1000-8000-00805f9b34fb/00002a37-0000-1000-8000-00805f9b34fb";

    #[test]
    fn the_config_of_a_recording() {
        let chosen = [
            info(0xffe0, 0xffe1),
            info(0x180d, 0x2a37),
            info(0xffe0, 0xffe1),
        ];
        let config = session_config(&args(None), 1_798_049_045_123, &device(), &chosen);
        assert_eq!(config.sources, [ONE, TWO]);
        assert!(config.gdl90_sources.is_empty());
        let names = [(TWO, "ble:2a37"), (ONE, "ble:ffe1")]
            .map(|(label, name)| (label.to_owned(), name.to_owned()));
        assert_eq!(config.status_names, names.into());
        assert_eq!(config.silence_alarm, Duration::MAX);
        assert_eq!(config.profile, "bluetooth");
        assert!(config.tool.starts_with("adsb-bluetooth-recorder "));
        assert_eq!(config.meta["device"], "ID-1");
        assert_eq!(config.meta["name"], "Sentry");
        assert_eq!(config.max_duration, None);
        assert_eq!(config.status, StatusMode::Stderr);
        assert_eq!(
            config.out_path,
            PathBuf::from(default_file_name("bluetooth", 1_798_049_045_123))
        );
        let name = config.out_path.to_str().unwrap();
        assert!(name.starts_with("adsb-bluetooth-2026"), "{name}");
    }

    #[test]
    fn the_options_go_into_the_config() {
        let mut args = args(Some(PathBuf::from("mine.jsonl")));
        args.seconds = Some(90);
        args.quiet = true;
        let nameless = Device {
            name: None,
            ..device()
        };
        let config = session_config(&args, 0, &nameless, &[]);
        assert_eq!(config.out_path, PathBuf::from("mine.jsonl"));
        assert_eq!(config.max_duration, Some(Duration::from_secs(90)));
        assert_eq!(config.status, StatusMode::Quiet);
        assert!(!config.meta.contains_key("name"));
    }

    #[test]
    fn a_notification_is_an_event_with_its_label_and_its_bytes() {
        let chosen = [info(0xffe0, 0xffe1)];
        let value = vec![0x7e, 0x00, 0xff, b'a', 0x7e];
        let (header, records) = recorded(
            "event",
            |path| session_config(&args(Some(path)), 0, &device(), &chosen),
            |sink| {
                for value in [value.clone(), Vec::new()] {
                    put_notification(
                        sink,
                        "ID-1",
                        ValueNotification {
                            uuid: uuid_from_u16(0xffe1),
                            service_uuid: uuid_from_u16(0xffe0),
                            value,
                        },
                    );
                }
            },
        );
        assert_eq!(header.sources, [ONE]);
        assert_eq!(header.profile, "bluetooth");
        let events: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                Record::Event(event) => Some(event),
                _ => None,
            })
            .collect();
        assert_eq!(events.len(), 2);
        for event in &events {
            assert_eq!(event.src, ONE);
            assert_eq!(event.dir, Direction::In);
            assert_eq!(event.peer.as_deref(), Some("ID-1"));
        }
        // Bytes that happen to be text are still written as bytes.
        assert_eq!(events[0].payload, Payload::Bytes(value));
        assert_eq!(events[1].payload, Payload::Bytes(Vec::new()));
    }

    #[test]
    fn a_note_for_each_service_and_characteristic() {
        let services = [
            ServiceInfo {
                uuid: uuid_from_u16(0xffe0),
                primary: true,
            },
            ServiceInfo {
                uuid: uuid_from_u16(0x180d),
                primary: false,
            },
        ];
        let listed = [info(0xffe0, 0xffe1), info(0x180d, 0x2a37)];
        let (_, records) = recorded(
            "notes",
            |path| session_config(&args(Some(path)), 0, &device(), &listed),
            |sink| note_found(sink, &services, &listed),
        );
        let notes: Vec<_> = records
            .iter()
            .filter_map(|record| match record {
                Record::Note(note) => Some(note),
                _ => None,
            })
            .collect();
        assert_eq!(notes.len(), 4);
        assert!(notes.iter().all(|note| note.level == Level::Info));
        assert_eq!(
            notes[0].note,
            "service 0000ffe0-0000-1000-8000-00805f9b34fb, primary"
        );
        assert!(notes[1].note.ends_with(", secondary"));
        assert_eq!((&notes[0].src, &notes[1].src), (&None, &None));
        assert_eq!(notes[2].src.as_deref(), Some(ONE));
        assert_eq!(
            notes[3].note,
            "characteristic 00002a37-0000-1000-8000-00805f9b34fb of service \
             0000180d-0000-1000-8000-00805f9b34fb: read, notify"
        );
    }
}
