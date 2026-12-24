//! Any receiver that sends to UDP port 4000. It only listens.

use super::Table;

pub(super) const TABLE: Table = Table {
    name: "generic",
    host: None,
    udp_port: 4000,
    websockets: &[],
    gets: &[],
    mode_switch: None,
    silent_udp_hint: false,
};
