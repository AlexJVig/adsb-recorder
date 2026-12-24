//! UUIDs, `src` labels and the lines that a person reads. Nothing here needs a
//! radio.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::BTreeMap;

use btleplug::api::CharPropFlags;
use btleplug::api::bleuuid::{uuid_from_u16, uuid_from_u32};
use uuid::Uuid;

use crate::found::{CharacteristicInfo, Device};

/// Where macOS keeps the permission to use Bluetooth.
const MACOS_PERMISSION: &str = "System Settings, Privacy & Security, Bluetooth";

/// Reads a UUID from text: the full form, or the short 16-bit form (`180d`) or
/// 32-bit form of a UUID of the Bluetooth standard, with or without `0x`.
pub fn parse_uuid(text: &str) -> Option<Uuid> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    // Looked at first, because `from_str_radix` also takes a sign.
    if digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        match digits.len() {
            4 => return u16::from_str_radix(digits, 16).ok().map(uuid_from_u16),
            8 => return u32::from_str_radix(digits, 16).ok().map(uuid_from_u32),
            _ => {}
        }
    }
    Uuid::try_parse(text).ok()
}

/// The `src` label of a characteristic: `ble:<service>/<characteristic>`, as
/// [`adsb_recorder_core::format`] says.
pub fn label(service: &Uuid, characteristic: &Uuid) -> String {
    // The `Display` form of a UUID is lowercase, 8-4-4-4-12.
    format!("ble:{service}/{characteristic}")
}

/// A short name for the status line for each chosen source, by its label. A
/// label is 77 characters, so two of them are wider than most terminals.
///
/// The name is `ble:<characteristic>`, in the short form of the UUID. Sources
/// that would get the same name get the service in front. Those that are then
/// still the same get no name, so that the line shows their labels.
pub fn status_names(chosen: &[CharacteristicInfo]) -> BTreeMap<String, String> {
    // By label, so that a source listed two times is not taken for two.
    let sources: BTreeMap<String, (String, String)> = chosen
        .iter()
        .map(|info| {
            let short = (short_uuid(&info.service), short_uuid(&info.characteristic));
            (label(&info.service, &info.characteristic), short)
        })
        .collect();
    let mut names = BTreeMap::new();
    for (label, short) in &sources {
        let (service, characteristic) = short;
        let with_its_characteristic = sources.values().filter(|(_, c)| c == characteristic);
        let with_both = sources.values().filter(|&other| other == short);
        if with_its_characteristic.count() == 1 {
            names.insert(label.clone(), format!("ble:{characteristic}"));
        } else if with_both.count() == 1 {
            names.insert(label.clone(), format!("ble:{service}/{characteristic}"));
        }
    }
    names
}

/// The four hex digits of a UUID that is made from a 16-bit number of the
/// Bluetooth standard, else the first eight hex digits.
fn short_uuid(uuid: &Uuid) -> String {
    let first = uuid.as_fields().0;
    match u16::try_from(first) {
        Ok(number) if *uuid == uuid_from_u16(number) => format!("{number:04x}"),
        _ => format!("{first:08x}"),
    }
}

/// The properties of a characteristic in words.
pub fn properties_text(properties: CharPropFlags) -> String {
    const WORDS: [(CharPropFlags, &str); 8] = [
        (CharPropFlags::BROADCAST, "broadcast"),
        (CharPropFlags::READ, "read"),
        (
            CharPropFlags::WRITE_WITHOUT_RESPONSE,
            "write without response",
        ),
        (CharPropFlags::WRITE, "write"),
        (CharPropFlags::NOTIFY, "notify"),
        (CharPropFlags::INDICATE, "indicate"),
        (CharPropFlags::AUTHENTICATED_SIGNED_WRITES, "signed write"),
        (CharPropFlags::EXTENDED_PROPERTIES, "extended properties"),
    ];
    let words: Vec<&str> = WORDS
        .iter()
        .filter(|(flag, _)| properties.contains(*flag))
        .map(|&(_, word)| word)
        .collect();
    if words.is_empty() {
        "no properties".to_owned()
    } else {
        words.join(", ")
    }
}

/// The text with its control characters written as escapes. A name comes from
/// whatever device is near, so it must not break a line or command the
/// terminal.
pub fn printable(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// The name of a device for a person.
pub fn name_text(device: &Device) -> Cow<'_, str> {
    device
        .name
        .as_deref()
        .map_or(Cow::Borrowed("(no name)"), printable)
}

/// The line of `--scan` for one device.
pub fn scan_line(device: &Device) -> String {
    let mut line = format!("{}  id={}", name_text(device), device.id);
    if let Some(rssi) = device.rssi {
        line.push_str(&format!("  signal={rssi} dBm"));
    }
    if !device.services.is_empty() {
        let services: Vec<String> = device.services.iter().map(Uuid::to_string).collect();
        line.push_str("  services=");
        line.push_str(&services.join(","));
    }
    line
}

/// Puts the devices with the strongest signal first, and those with no known
/// signal last.
pub fn sort_by_signal(devices: &mut [Device]) {
    devices.sort_by(|a, b| {
        // `None` is less than any `Some`, so in reverse it comes last.
        (Reverse(a.rssi), &a.name, &a.id).cmp(&(Reverse(b.rssi), &b.name, &b.id))
    });
}

/// The error line when no device matched in the whole scan time. `seen` is the
/// number of devices that the scan did see.
pub fn not_found_text(wanted: &str, seconds: u64, seen: usize) -> String {
    let wanted = printable(wanted);
    let start = format!("no device with the name or id \"{wanted}\" in {seconds} s");
    match seen {
        // Nothing at all often means that the system hides everything.
        0 => format!("{start}: no Bluetooth LE device was seen at all"),
        1 => format!("{start}: 1 other device was seen (list it with --scan)"),
        _ => format!("{start}: {seen} other devices were seen (list them with --scan)"),
    }
}

/// The error line when more than one device matched.
pub fn several_text(wanted: &str, matches: &[&Device]) -> String {
    let list: Vec<String> = matches.iter().map(|device| scan_line(device)).collect();
    format!(
        "more than one device matches \"{}\", so give the id of one: {}",
        printable(wanted),
        list.join(" | ")
    )
}

/// Adds, on macOS, where the permission to use Bluetooth is.
pub fn with_permission_hint(message: &str, macos: bool) -> String {
    if macos {
        format!("{message} (the permission for your terminal app is in {MACOS_PERMISSION})")
    } else {
        message.to_owned()
    }
}

fn refusal(message: &str) -> String {
    with_permission_hint(message, cfg!(target_os = "macos"))
}

/// The error line when the Mac or PC has no Bluetooth adapter.
pub fn no_adapter_text() -> String {
    refusal("no Bluetooth adapter found")
}

/// The error line when Bluetooth is switched off.
pub fn switched_off_text() -> String {
    refusal("Bluetooth is switched off")
}

/// The error line when the system does not say that Bluetooth is ready. It does
/// not say why: a refused permission looks the same.
pub fn not_ready_text() -> String {
    refusal("Bluetooth is not ready: it is not allowed or not available")
}

/// The line for an error of the Bluetooth library.
pub fn error_text(error: &btleplug::Error) -> String {
    match error {
        btleplug::Error::PermissionDenied => refusal("no permission to use Bluetooth"),
        btleplug::Error::NoAdapterAvailable => no_adapter_text(),
        other => printable(&other.to_string()).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEART: &str = "0000180d-0000-1000-8000-00805f9b34fb";
    const LONG: &str = "6e400001-b5a3-f393-e0a9-e50e24dcca9e";

    #[test]
    fn a_full_uuid() {
        assert_eq!(parse_uuid(LONG).unwrap().to_string(), LONG);
        assert_eq!(
            parse_uuid(&LONG.to_uppercase()).unwrap().to_string(),
            LONG,
            "uppercase is taken, and becomes lowercase"
        );
        assert_eq!(
            parse_uuid(&LONG.replace('-', "")).unwrap().to_string(),
            LONG
        );
    }

    #[test]
    fn a_short_uuid() {
        for text in ["180d", "180D", "0x180d", "0X180D"] {
            assert_eq!(parse_uuid(text).unwrap().to_string(), HEART, "{text}");
        }
        assert_eq!(
            parse_uuid("0000180d").unwrap().to_string(),
            HEART,
            "the 32-bit form"
        );
        assert_eq!(
            parse_uuid("0xfedcba98").unwrap().to_string(),
            "fedcba98-0000-1000-8000-00805f9b34fb"
        );
    }

    #[test]
    fn not_a_uuid() {
        for text in [
            "",
            "0x",
            "18",
            "180",
            "180dd",
            "180g",
            "+80d",
            "-80d",
            " 180d",
            "180d ",
            "1234567",
            "123456789",
            "0x6e400001-b5a3-f393-e0a9-e50e24dcca9e",
            "6e400001-b5a3-f393-e0a9",
            "heart",
            "ble:180d",
        ] {
            assert_eq!(parse_uuid(text), None, "{text:?}");
        }
    }

    #[test]
    fn the_label_is_lowercase_and_in_the_full_form() {
        let service = parse_uuid("180D").unwrap();
        let characteristic = parse_uuid(&LONG.to_uppercase()).unwrap();
        assert_eq!(
            label(&service, &characteristic),
            format!("ble:{HEART}/{LONG}")
        );
    }

    fn source(service: &str, characteristic: &str) -> CharacteristicInfo {
        CharacteristicInfo {
            service: parse_uuid(service).unwrap(),
            characteristic: parse_uuid(characteristic).unwrap(),
            properties: CharPropFlags::NOTIFY,
        }
    }

    /// The short name of each source, in the order of `chosen`.
    fn names_of(chosen: &[CharacteristicInfo]) -> Vec<Option<String>> {
        let names = status_names(chosen);
        chosen
            .iter()
            .map(|c| names.get(&label(&c.service, &c.characteristic)).cloned())
            .collect()
    }

    #[test]
    fn a_uuid_of_the_standard_is_named_by_its_four_digits() {
        let chosen = [source("180d", "2A37")];
        assert_eq!(names_of(&chosen), [Some("ble:2a37".to_owned())]);
    }

    #[test]
    fn any_other_uuid_is_named_by_its_first_eight_digits() {
        let chosen = [
            source(LONG, LONG),
            // On the Bluetooth base, but from a 32-bit number.
            source("180d", "fedcba98"),
            // Starts with four zeros, but is not on the base.
            source("180d", "00002a37-b5a3-f393-e0a9-e50e24dcca9e"),
        ];
        let expected = ["ble:6e400001", "ble:fedcba98", "ble:00002a37"];
        assert_eq!(names_of(&chosen), expected.map(|n| Some(n.to_owned())));
    }

    #[test]
    fn sources_with_one_short_name_get_the_service_in_front() {
        let chosen = [
            source("180d", "2a37"),
            source(LONG, "2a37"),
            source("180d", "2a38"),
        ];
        let expected = ["ble:180d/2a37", "ble:6e400001/2a37", "ble:2a38"];
        assert_eq!(names_of(&chosen), expected.map(|n| Some(n.to_owned())));
    }

    #[test]
    fn sources_that_are_still_the_same_keep_their_labels() {
        // It differs from `LONG` only after the first eight digits.
        let twin = "6e400001-0000-0000-0000-000000000000";
        let chosen = [
            source("180d", LONG),
            source("180d", twin),
            source("180f", LONG),
        ];
        assert_eq!(
            names_of(&chosen),
            [None, None, Some("ble:180f/6e400001".to_owned())]
        );
    }

    #[test]
    fn a_source_listed_two_times_is_one_source() {
        let chosen = [source("180d", "2a37"), source("180d", "2a37")];
        assert_eq!(status_names(&chosen).len(), 1);
        assert_eq!(names_of(&chosen)[0].as_deref(), Some("ble:2a37"));
        assert!(status_names(&[]).is_empty());
    }

    #[test]
    fn properties_in_words() {
        assert_eq!(properties_text(CharPropFlags::empty()), "no properties");
        assert_eq!(properties_text(CharPropFlags::NOTIFY), "notify");
        assert_eq!(
            properties_text(CharPropFlags::all()),
            "broadcast, read, write without response, write, notify, indicate, \
             signed write, extended properties"
        );
    }

    #[test]
    fn a_name_cannot_command_the_terminal() {
        assert_eq!(printable("Stratux é ✈"), "Stratux é ✈");
        assert_eq!(printable("a\nb\x1b[2Jc\0"), "a\\nb\\u{1b}[2Jc\\u{0}");
    }

    fn device(name: Option<&str>, rssi: Option<i16>, id: &str) -> Device {
        Device {
            id: id.to_owned(),
            name: name.map(str::to_owned),
            rssi,
            services: Vec::new(),
        }
    }

    #[test]
    fn a_scan_line_with_all_that_is_known() {
        let mut full = device(Some("Sentry 12"), Some(-67), "AB-CD");
        full.services = vec![parse_uuid("180d").unwrap(), parse_uuid(LONG).unwrap()];
        assert_eq!(
            scan_line(&full),
            format!("Sentry 12  id=AB-CD  signal=-67 dBm  services={HEART},{LONG}")
        );
    }

    #[test]
    fn a_scan_line_with_little_known() {
        assert_eq!(scan_line(&device(None, None, "x")), "(no name)  id=x");
        assert_eq!(
            scan_line(&device(Some("a\rb"), None, "x")),
            "a\\rb  id=x",
            "one line for each device"
        );
    }

    #[test]
    fn the_strongest_signal_comes_first() {
        let mut devices = [
            device(Some("unknown"), None, "1"),
            device(Some("far"), Some(-90), "2"),
            device(Some("near"), Some(-40), "3"),
            device(Some("b"), Some(-60), "4"),
            device(Some("a"), Some(-60), "5"),
        ];
        sort_by_signal(&mut devices);
        let order: Vec<&str> = devices.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(order, ["3", "5", "4", "2", "1"]);
    }

    #[test]
    fn the_line_when_nothing_is_found() {
        assert_eq!(
            not_found_text("Sentry", 15, 0),
            "no device with the name or id \"Sentry\" in 15 s: \
             no Bluetooth LE device was seen at all"
        );
        assert!(not_found_text("S", 1, 1).contains("1 other device was seen"));
        assert!(not_found_text("S", 1, 7).contains("7 other devices were seen"));
    }

    #[test]
    fn the_line_for_several_matches_lists_them() {
        let one = device(Some("Twin"), Some(-50), "id1");
        let two = device(Some("twin"), None, "id2");
        assert_eq!(
            several_text("twin", &[&one, &two]),
            "more than one device matches \"twin\", so give the id of one: \
             Twin  id=id1  signal=-50 dBm | twin  id=id2"
        );
    }

    #[test]
    fn the_permission_hint_is_for_macos() {
        assert_eq!(
            with_permission_hint("no", true),
            "no (the permission for your terminal app is in \
             System Settings, Privacy & Security, Bluetooth)"
        );
        assert_eq!(with_permission_hint("no", false), "no");
    }

    #[test]
    fn each_refusal_is_one_line() {
        let denied = error_text(&btleplug::Error::PermissionDenied);
        assert!(denied.starts_with("no permission to use Bluetooth"));
        assert_eq!(
            error_text(&btleplug::Error::NoAdapterAvailable),
            no_adapter_text()
        );
        for line in [
            denied,
            no_adapter_text(),
            switched_off_text(),
            not_ready_text(),
        ] {
            assert!(!line.contains('\n'), "{line}");
            assert_eq!(
                line.contains(MACOS_PERMISSION),
                cfg!(target_os = "macos"),
                "{line}"
            );
        }
        let other = error_text(&btleplug::Error::RuntimeError("a\nb".to_owned()));
        assert_eq!(other, "Runtime Error: a\\nb");
    }
}
