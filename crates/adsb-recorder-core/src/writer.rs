//! Writes a recording.

use std::fs::File;
use std::io::{self, BufWriter, Write};

use crate::record::{self, Event, Footer, Header, Note};

/// A place to write a recording to, which can be asked to make the data safe.
pub trait SyncWrite: Write {
    /// Puts what was written on the disk, as far as this place can.
    fn sync(&mut self) -> io::Result<()>;
}

impl SyncWrite for File {
    fn sync(&mut self) -> io::Result<()> {
        self.sync_data()
    }
}

/// A buffer in memory has no disk: there is nothing to do.
impl SyncWrite for Vec<u8> {
    fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<W: SyncWrite + ?Sized> SyncWrite for &mut W {
    fn sync(&mut self) -> io::Result<()> {
        (**self).sync()
    }
}

/// Writes one recording: the header first, then events and notes, then the
/// footer.
///
/// Lines are buffered. Call [`RecordingWriter::sync`] to make them safe. A
/// writer that is dropped without [`RecordingWriter::finish`] leaves a file
/// with no footer, which says that it did not end cleanly.
#[derive(Debug)]
pub struct RecordingWriter<W: SyncWrite> {
    out: BufWriter<W>,
    line: Vec<u8>,
    events: u64,
    bytes: u64,
}

impl<W: SyncWrite> RecordingWriter<W> {
    /// Starts a recording: writes the header and flushes it.
    pub fn new(out: W, header: &Header) -> io::Result<Self> {
        let mut writer = RecordingWriter {
            out: BufWriter::new(out),
            line: Vec::new(),
            events: 0,
            bytes: 0,
        };
        record::header_json(&mut writer.line, header)?;
        writer.end_line()?;
        writer.flush()?;
        Ok(writer)
    }

    /// Writes an event and counts it.
    pub fn write_event(&mut self, event: &Event) -> io::Result<()> {
        record::event_json(&mut self.line, event)?;
        self.end_line()?;
        self.events += 1;
        self.bytes += event.payload.len() as u64;
        Ok(())
    }

    /// Writes a note.
    pub fn write_note(&mut self, note: &Note) -> io::Result<()> {
        record::note_json(&mut self.line, note)?;
        self.end_line()
    }

    /// The number of events written.
    pub fn events(&self) -> u64 {
        self.events
    }

    /// The sum of the payload sizes of the events written, in bytes.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Gives the buffered lines to the place below. It does not sync.
    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }

    /// Flushes, then syncs.
    pub fn sync(&mut self) -> io::Result<()> {
        self.out.flush()?;
        self.out.get_mut().sync()
    }

    /// Writes the footer with the time `t` (nanoseconds since the start),
    /// flushes and syncs. Gives back the footer and the place written to.
    pub fn finish(mut self, t: u64, reason: &str) -> io::Result<(Footer, W)> {
        let footer = Footer {
            t,
            reason: reason.to_owned(),
            events: self.events,
            bytes: self.bytes,
        };
        record::footer_json(&mut self.line, &footer)?;
        self.end_line()?;
        self.sync()?;
        let out = self.out.into_inner().map_err(|error| error.into_error())?;
        Ok((footer, out))
    }

    fn end_line(&mut self) -> io::Result<()> {
        self.line.push(b'\n');
        let written = self.out.write_all(&self.line);
        self.line.clear();
        written
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::record::{Direction, Level, Payload};

    #[derive(Default)]
    struct Counting {
        data: Vec<u8>,
        syncs: u32,
    }

    impl Write for Counting {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.data.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl SyncWrite for Counting {
        fn sync(&mut self) -> io::Result<()> {
            self.syncs += 1;
            Ok(())
        }
    }

    fn header() -> Header {
        Header {
            started_unix_ms: 0,
            started_utc: "1970-01-01T00:00:00.000Z".to_owned(),
            tool: "test 0".to_owned(),
            profile: "generic".to_owned(),
            os: "none".to_owned(),
            sources: vec!["udp:1".to_owned()],
            meta: BTreeMap::new(),
        }
    }

    fn lines(data: &[u8]) -> usize {
        data.iter().filter(|&&b| b == b'\n').count()
    }

    #[test]
    fn the_header_is_flushed_at_once() {
        let mut out = Counting::default();
        let writer = RecordingWriter::new(&mut out, &header()).unwrap();
        // The writer still borrows `out` while it lives: end it with no footer.
        drop(writer);
        assert_eq!(lines(&out.data), 1);
        assert!(out.data.starts_with(br#"{"type":"header""#));
    }

    #[test]
    fn counts_payload_bytes_and_events_but_not_notes() {
        let mut out = Counting::default();
        let mut writer = RecordingWriter::new(&mut out, &header()).unwrap();
        for payload in [
            Payload::Bytes(vec![0; 3]),
            Payload::Text("é".to_owned()),
            Payload::Bytes(Vec::new()),
        ] {
            writer
                .write_event(&Event {
                    t: 1,
                    src: "udp:1".to_owned(),
                    dir: Direction::In,
                    peer: None,
                    payload,
                })
                .unwrap();
        }
        writer
            .write_note(&Note {
                t: 2,
                level: Level::Info,
                src: None,
                note: "a".to_owned(),
            })
            .unwrap();
        assert_eq!((writer.events(), writer.bytes()), (3, 5));
        let (footer, _) = writer.finish(3, "done").unwrap();
        assert_eq!((footer.events, footer.bytes, footer.t), (3, 5, 3));
        assert_eq!(out.syncs, 1);
        assert_eq!(lines(&out.data), 6);
        assert!(out.data.ends_with(
            b"{\"type\":\"footer\",\"t\":3,\"reason\":\"done\",\"events\":3,\"bytes\":5}\n"
        ));
    }
}
