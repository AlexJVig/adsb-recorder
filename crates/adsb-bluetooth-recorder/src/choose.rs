//! Which device, and which of its characteristics. Nothing here needs a radio.

use std::fmt;

use btleplug::api::CharPropFlags;
use uuid::Uuid;

use crate::found::CharacteristicInfo;
use crate::text::{label, properties_text};

/// Which devices a wanted name or id names. The numbers are places in the list
/// that was searched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceChoice {
    /// No device matches.
    NoMatch,
    /// Exactly one device matches.
    One(usize),
    /// More than one device matches, so none can be taken.
    Several(Vec<usize>),
}

/// Looks for `wanted` in a list of `(id, name)` pairs.
///
/// An exact id match counts first. Only when there is none, an exact name
/// match counts. Only when there is none of those, a name match that ignores
/// case counts.
pub fn choose_device(devices: &[(&str, Option<&str>)], wanted: &str) -> DeviceChoice {
    let matching = |matches: &dyn Fn(&str, Option<&str>) -> bool| -> Vec<usize> {
        devices
            .iter()
            .enumerate()
            .filter(|&(_, &(id, name))| matches(id, name))
            .map(|(place, _)| place)
            .collect()
    };
    let lower = wanted.to_lowercase();
    let mut found = matching(&|id, _| id == wanted);
    if found.is_empty() {
        found = matching(&|_, name| name == Some(wanted));
    }
    if found.is_empty() {
        found = matching(&|_, name| name.is_some_and(|name| name.to_lowercase() == lower));
    }
    match found.as_slice() {
        [] => DeviceChoice::NoMatch,
        &[one] => DeviceChoice::One(one),
        _ => DeviceChoice::Several(found),
    }
}

/// True if the characteristic can send values by itself, so that a
/// subscription gives data.
pub fn can_notify(properties: CharPropFlags) -> bool {
    properties.intersects(CharPropFlags::NOTIFY | CharPropFlags::INDICATE)
}

/// Why no characteristic could be chosen. Its `Display` form is one line that
/// also lists what the device has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChooseError {
    /// Nothing on the device can notify or indicate.
    NothingNotifies {
        /// Every characteristic of the device.
        has: Vec<CharacteristicInfo>,
    },
    /// A named characteristic is not on the device.
    NotOnDevice {
        /// The UUID that was asked for.
        wanted: Uuid,
        /// Every characteristic of the device.
        has: Vec<CharacteristicInfo>,
    },
    /// A named characteristic is there, but it cannot notify or indicate.
    CannotNotify {
        /// The UUID that was asked for.
        wanted: Uuid,
        /// Every characteristic of the device.
        has: Vec<CharacteristicInfo>,
    },
}

impl fmt::Display for ChooseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let has = match self {
            ChooseError::NothingNotifies { has } => {
                f.write_str("no characteristic of the device can notify or indicate")?;
                has
            }
            ChooseError::NotOnDevice { wanted, has } => {
                write!(f, "the device has no characteristic {wanted}")?;
                has
            }
            ChooseError::CannotNotify { wanted, has } => {
                write!(f, "the characteristic {wanted} cannot notify or indicate")?;
                has
            }
        };
        if has.is_empty() {
            return f.write_str("; it has no characteristic at all");
        }
        f.write_str("; it has, as service/characteristic:")?;
        for (place, info) in has.iter().enumerate() {
            let separator = if place == 0 { "" } else { "," };
            let label = label(&info.service, &info.characteristic);
            // The same form as a label, without the kind in front of it.
            let pair = label.strip_prefix("ble:").unwrap_or(&label);
            write!(
                f,
                "{separator} {pair} ({})",
                properties_text(info.properties)
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for ChooseError {}

/// The characteristics to subscribe to, in the order in which the device lists
/// them.
///
/// With no `wanted` UUIDs: all that can notify or indicate. With `wanted`
/// UUIDs: only those, and each of them must be on the device and be able to
/// notify or indicate. A UUID that two services hold gives both.
pub fn choose_characteristics(
    listed: &[CharacteristicInfo],
    wanted: &[Uuid],
) -> Result<Vec<CharacteristicInfo>, ChooseError> {
    let has = || listed.to_vec();
    for &wanted in wanted {
        let mut named = listed.iter().filter(|c| c.characteristic == wanted);
        if named.clone().next().is_none() {
            return Err(ChooseError::NotOnDevice { wanted, has: has() });
        }
        if !named.any(|c| can_notify(c.properties)) {
            return Err(ChooseError::CannotNotify { wanted, has: has() });
        }
    }
    let chosen: Vec<CharacteristicInfo> = listed
        .iter()
        .filter(|c| wanted.is_empty() || wanted.contains(&c.characteristic))
        .filter(|c| can_notify(c.properties))
        .copied()
        .collect();
    if chosen.is_empty() {
        return Err(ChooseError::NothingNotifies { has: has() });
    }
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use btleplug::api::bleuuid::uuid_from_u16;

    use super::*;

    const DEVICES: [(&str, Option<&str>); 6] = [
        ("aaaa", Some("Sentry")),
        ("bbbb", Some("Stratux")),
        ("cccc", Some("SENTRY")),
        ("dddd", None),
        ("eeee", Some("Twin")),
        ("ffff", Some("Twin")),
    ];

    #[test]
    fn an_exact_id_wins() {
        assert_eq!(choose_device(&DEVICES, "bbbb"), DeviceChoice::One(1));
        assert_eq!(choose_device(&DEVICES, "dddd"), DeviceChoice::One(3));
        // An id wins over a name that is the same text.
        let devices = [("x", Some("y")), ("y", Some("z"))];
        assert_eq!(choose_device(&devices, "y"), DeviceChoice::One(1));
    }

    #[test]
    fn an_id_is_compared_exactly() {
        assert_eq!(choose_device(&DEVICES, "BBBB"), DeviceChoice::NoMatch);
        assert_eq!(choose_device(&DEVICES, "bbb"), DeviceChoice::NoMatch);
    }

    #[test]
    fn an_exact_name_wins_over_one_that_ignores_case() {
        assert_eq!(choose_device(&DEVICES, "Sentry"), DeviceChoice::One(0));
        assert_eq!(choose_device(&DEVICES, "SENTRY"), DeviceChoice::One(2));
    }

    #[test]
    fn a_name_can_be_found_ignoring_case() {
        assert_eq!(choose_device(&DEVICES, "stratux"), DeviceChoice::One(1));
        assert_eq!(
            choose_device(&[("1", Some("Ärger"))], "ärger"),
            DeviceChoice::One(0)
        );
    }

    #[test]
    fn several_matches_are_all_given() {
        assert_eq!(
            choose_device(&DEVICES, "sentry"),
            DeviceChoice::Several(vec![0, 2])
        );
        assert_eq!(
            choose_device(&DEVICES, "Twin"),
            DeviceChoice::Several(vec![4, 5])
        );
    }

    #[test]
    fn no_part_of_a_name_and_no_nameless_device_matches() {
        assert_eq!(choose_device(&DEVICES, "Strat"), DeviceChoice::NoMatch);
        assert_eq!(choose_device(&DEVICES, "Stratux "), DeviceChoice::NoMatch);
        assert_eq!(choose_device(&DEVICES, "(no name)"), DeviceChoice::NoMatch);
        assert_eq!(choose_device(&[], "Sentry"), DeviceChoice::NoMatch);
    }

    fn info(service: u16, characteristic: u16, properties: CharPropFlags) -> CharacteristicInfo {
        CharacteristicInfo {
            service: uuid_from_u16(service),
            characteristic: uuid_from_u16(characteristic),
            properties,
        }
    }

    fn listed() -> Vec<CharacteristicInfo> {
        vec![
            info(0x1800, 0x2a00, CharPropFlags::READ),
            info(0x180d, 0x2a37, CharPropFlags::NOTIFY),
            info(0x180d, 0x2a39, CharPropFlags::WRITE),
            info(
                0xffe0,
                0xffe1,
                CharPropFlags::INDICATE | CharPropFlags::READ,
            ),
            info(0xfff0, 0x2a37, CharPropFlags::NOTIFY),
        ]
    }

    #[test]
    fn notify_and_indicate_count() {
        assert!(can_notify(CharPropFlags::NOTIFY));
        assert!(can_notify(CharPropFlags::INDICATE));
        assert!(can_notify(CharPropFlags::READ | CharPropFlags::NOTIFY));
        assert!(!can_notify(CharPropFlags::READ | CharPropFlags::WRITE));
        assert!(!can_notify(CharPropFlags::empty()));
    }

    #[test]
    fn all_that_can_notify_by_default() {
        let listed = listed();
        let chosen = choose_characteristics(&listed, &[]).unwrap();
        assert_eq!(chosen, [listed[1], listed[3], listed[4]]);
    }

    #[test]
    fn only_the_named_ones() {
        let listed = listed();
        let chosen = choose_characteristics(&listed, &[uuid_from_u16(0xffe1)]).unwrap();
        assert_eq!(chosen, [listed[3]]);
        // Two services hold it, and it is named two times.
        let twice = [uuid_from_u16(0x2a37), uuid_from_u16(0x2a37)];
        let chosen = choose_characteristics(&listed, &twice).unwrap();
        assert_eq!(chosen, [listed[1], listed[4]]);
    }

    #[test]
    fn a_name_that_the_device_does_not_have_lists_what_it_has() {
        let wanted = [uuid_from_u16(0x2a37), uuid_from_u16(0xbeef)];
        let error = choose_characteristics(&listed(), &wanted).unwrap_err();
        assert_eq!(
            error,
            ChooseError::NotOnDevice {
                wanted: uuid_from_u16(0xbeef),
                has: listed()
            }
        );
        let text = error.to_string();
        assert!(
            text.starts_with(
                "the device has no characteristic 0000beef-0000-1000-8000-00805f9b34fb; it has"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                " 0000180d-0000-1000-8000-00805f9b34fb/00002a37-0000-1000-8000-00805f9b34fb (notify),"
            ),
            "{text}"
        );
        assert!(text.ends_with(" (notify)"), "{text}");
        assert!(!text.contains('\n') && !text.contains("ble:"), "{text}");
    }

    #[test]
    fn a_named_one_that_cannot_notify_is_an_error() {
        let wanted = uuid_from_u16(0x2a00);
        let error = choose_characteristics(&listed(), &[wanted]).unwrap_err();
        assert_eq!(
            error,
            ChooseError::CannotNotify {
                wanted,
                has: listed()
            }
        );
        assert!(error.to_string().contains("cannot notify or indicate; it"));
    }

    #[test]
    fn a_device_with_nothing_to_subscribe_to() {
        let listed = vec![info(0x1800, 0x2a00, CharPropFlags::READ)];
        let error = choose_characteristics(&listed, &[]).unwrap_err();
        assert_eq!(
            error,
            ChooseError::NothingNotifies {
                has: listed.clone()
            }
        );
        assert!(error.to_string().ends_with(" (read)"));
        let error = choose_characteristics(&[], &[]).unwrap_err();
        assert!(error.to_string().ends_with("no characteristic at all"));
    }
}
