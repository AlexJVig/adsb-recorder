//! The Stratux. The paths are those of its public source,
//! `main/managementinterface.go`.

use std::net::{IpAddr, Ipv4Addr};

use super::{StreamPath, Table};

pub(super) const TABLE: Table = Table {
    name: "stratux",
    host: Some(IpAddr::V4(Ipv4Addr::new(192, 168, 10, 1))),
    udp_port: 4000,
    websockets: &[
        // It has a message only when there is something in the air.
        StreamPath {
            path: "/traffic",
            steady: false,
        },
        // Its source writes it each second.
        StreamPath {
            path: "/status",
            steady: true,
        },
    ],
    // Only requests that read. A Stratux also has paths that restart it, shut
    // it down or change its settings: they are never to be listed here.
    //
    // Never `/getSettings` either, although it only reads. It answers with all
    // the settings, and they hold Wi-Fi passwords: the Stratux's own, and on
    // some versions those of other networks, such as the one at the owner's
    // home. A recording is copied and shared, and the recorder decodes nothing,
    // so it cannot leave a field out.
    gets: &["/getStatus", "/getSituation", "/getTowers"],
    mode_switch: None,
    silent_udp_hint: true,
};
