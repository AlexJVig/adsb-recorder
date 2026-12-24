//! ADS-B Recorder Core: the shared part of the ADS-B recorder family: the
//! recording file, the clock, the writer, the reader and the live status. It
//! has no link code.
//!
//! A recording holds what a receiver sends, byte for byte, with the time of
//! each piece. The module [`mod@format`] describes the file.
//!
//! A link crate records with a [`session::Session`]. Its source threads give
//! each unit to a [`session::Sink`].
//!
//! # Write and read a recording in memory
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! use adsb_recorder_core::reader::RecordingReader;
//! use adsb_recorder_core::record::{Direction, Event, Header, Payload, Record};
//! use adsb_recorder_core::writer::RecordingWriter;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let header = Header {
//!     started_unix_ms: 1_798_049_045_123,
//!     started_utc: "2026-12-23T18:04:05.123Z".to_owned(),
//!     tool: "example 1".to_owned(),
//!     profile: "generic".to_owned(),
//!     os: std::env::consts::OS.to_owned(),
//!     sources: vec!["udp:4000".to_owned()],
//!     meta: BTreeMap::new(),
//! };
//! let mut writer = RecordingWriter::new(Vec::new(), &header)?;
//! writer.write_event(&Event {
//!     t: 1_000,
//!     src: "udp:4000".to_owned(),
//!     dir: Direction::In,
//!     peer: None,
//!     payload: Payload::Bytes(vec![0x7e, 0x00, 0x7e]),
//! })?;
//! let (_footer, file) = writer.finish(2_000, "done")?;
//!
//! let reader = RecordingReader::new(file.as_slice())?;
//! assert_eq!(reader.header(), &header);
//! let mut payloads = Vec::new();
//! for record in reader {
//!     if let Record::Event(event) = record? {
//!         payloads.push(event.payload.into_bytes());
//!     }
//! }
//! assert_eq!(payloads, [[0x7e, 0x00, 0x7e]]);
//! # Ok(())
//! # }
//! ```

#![warn(missing_docs)]

pub mod clock;
/// The description of the recording file. This module has no code.
///
#[doc = include_str!("../FORMAT.md")]
pub mod format {}
pub mod gdl90;
pub mod reader;
pub mod record;
pub mod session;
pub mod stats;
pub mod status;
pub mod writer;

/// The example of the crate's README, so that the tests compile it.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeExample;
