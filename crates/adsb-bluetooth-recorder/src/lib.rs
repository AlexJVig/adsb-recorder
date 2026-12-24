//! ADS-B Bluetooth Recorder: records what an ADS-B receiver sends as
//! Bluetooth LE notifications.
//!
//! **This crate has not been tried on a real receiver, and it has not been run
//! against a radio at all.** It was written from the source and the examples
//! of the `btleplug` library. Only the parts that need no radio have tests.
//!
//! The command `adsbrec-bluetooth` lists the devices in range, or connects to
//! one as a Bluetooth LE central, subscribes to what it can notify, and writes
//! each notification into a recording file, byte for byte. It writes to no
//! characteristic and reads none, except what a subscription itself does.
//!
//! The parts:
//!
//! - [`args`]: the command line.
//! - [`found`]: what the radio found, as plain data.
//! - [`choose`]: which device and which characteristics.
//! - [`text`]: UUIDs, `src` labels and the lines that a person reads.
//! - [`record`]: what goes into the recording file.
//! - [`radio`]: the only part that talks to the radio.
//!
//! The recording file is described in [`adsb_recorder_core::format`].

#![warn(missing_docs)]

pub mod args;
pub mod choose;
pub mod found;
pub mod radio;
pub mod record;
pub mod text;

/// The crate and its version, as the header of a recording names it.
pub const TOOL: &str = concat!("adsb-bluetooth-recorder ", env!("CARGO_PKG_VERSION"));
