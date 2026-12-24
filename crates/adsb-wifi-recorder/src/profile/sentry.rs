//! The Sentry. These facts are from a third party's notes on one Sentry Plus
//! firmware: we have not confirmed them.

use std::net::{IpAddr, Ipv4Addr};

use super::{ModeSwitch, StreamPath, Table};

pub(super) const TABLE: Table = Table {
    name: "sentry",
    host: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 4, 1))),
    udp_port: 4000,
    // By the same notes, `/` sends 1 message each second and `/stats` 2. We
    // have not confirmed it. If one of them is silent at times after all, it
    // connects again each time it is silent for too long.
    websockets: &[
        StreamPath {
            path: "/",
            steady: true,
        },
        StreamPath {
            path: "/stats",
            steady: true,
        },
    ],
    gets: &["/?action=get", "/settings/?action=get"],
    mode_switch: Some(ModeSwitch {
        path: "/settings/?action=set",
        on: r#"{"publicGDL90": true}"#,
        off: r#"{"publicGDL90": false}"#,
    }),
    silent_udp_hint: false,
};
