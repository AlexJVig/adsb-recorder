//! The device profiles. Each is a small table in its own file: what to listen
//! to, what to ask for, and what may be sent. A table names no behavior that
//! the sources do not have.

use std::net::IpAddr;

mod generic;
mod sentry;
mod stratux;

/// A kind of receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// A Stratux: UDP, two WebSockets and three GET requests. Nothing on it is
    /// changed.
    Stratux,
    /// A Sentry: UDP, two WebSockets, two GET requests, and the mode switch.
    Sentry,
    /// Any receiver that sends UDP. Nothing is sent to it.
    Generic,
}

impl Profile {
    pub(crate) const ALL: [Profile; 3] = [Profile::Stratux, Profile::Sentry, Profile::Generic];

    /// The name on the command line and in the header of a recording.
    pub fn name(self) -> &'static str {
        self.table().name
    }

    /// The profile with this name.
    pub fn from_name(name: &str) -> Option<Profile> {
        Profile::ALL
            .into_iter()
            .find(|profile| profile.name() == name)
    }

    pub(crate) fn table(self) -> &'static Table {
        match self {
            Profile::Stratux => &stratux::TABLE,
            Profile::Sentry => &sentry::TABLE,
            Profile::Generic => &generic::TABLE,
        }
    }
}

/// What a profile is made of.
#[derive(Debug)]
pub(crate) struct Table {
    pub name: &'static str,
    /// The receiver's usual address. `None` for a profile that only listens:
    /// it then connects to nothing.
    pub host: Option<IpAddr>,
    pub udp_port: u16,
    /// The WebSocket streams.
    pub websockets: &'static [StreamPath],
    /// The paths that are asked for one time at the start.
    pub gets: &'static [&'static str],
    pub mode_switch: Option<ModeSwitch>,
    /// Whether to say something when the receiver answers but sends no UDP.
    pub silent_udp_hint: bool,
}

/// One WebSocket stream of a receiver.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StreamPath {
    pub path: &'static str,
    /// The receiver sends on it at least each few seconds, whatever happens in
    /// the air. So a long silence means that the connection is dead.
    pub steady: bool,
}

/// The one thing that a recorder may send that changes a receiver.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ModeSwitch {
    /// Where the two bodies are sent, with POST.
    pub path: &'static str,
    /// The body that turns the mode on.
    pub on: &'static str,
    /// The body that turns it off.
    pub off: &'static str,
}
