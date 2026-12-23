//! Reads a recording.

use std::fmt;
use std::io::{self, BufRead};

use serde::de::IgnoredAny;

use crate::record::{Header, LineError, Record};

/// What can go wrong when a recording is read.
#[derive(Debug)]
pub enum ReadError {
    /// The input could not be read. Nothing comes after this.
    Io(io::Error),
    /// The first line is not a header of this format.
    NoHeader(String),
    /// The header has a version that this library does not know.
    UnknownVersion(u64),
    /// One line could not be read. The lines after it still come.
    BadLine {
        /// The line number in the file. The header is line 1.
        line: u64,
        /// Why the line is bad.
        reason: String,
    },
    /// The file was cut inside its last line. All the lines before it have
    /// come. Nothing comes after this.
    CutLine {
        /// The line number of the cut line.
        line: u64,
    },
    /// The file has no footer at its end: it did not end cleanly. All its
    /// lines have come. Nothing comes after this.
    NoFooter,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadError::Io(error) => write!(f, "cannot read the recording: {error}"),
            ReadError::NoHeader(reason) => write!(f, "not a recording: {reason}"),
            ReadError::UnknownVersion(version) => {
                write!(f, "unknown version {version} of the recording format")
            }
            ReadError::BadLine { line, reason } => write!(f, "line {line}: {reason}"),
            ReadError::CutLine { line } => write!(f, "the file was cut at line {line}"),
            ReadError::NoFooter => {
                f.write_str("the file has no footer: the recording did not end cleanly")
            }
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ReadError::Io(error) => Some(error),
            _ => None,
        }
    }
}

/// Reads one recording: the header first, then each record.
///
/// As an iterator it gives the events, the notes and the footer in the order of
/// the file. Lines with an unknown `type` are skipped and counted. If the file
/// did not end cleanly, the last item is [`ReadError::CutLine`] or
/// [`ReadError::NoFooter`].
#[derive(Debug)]
pub struct RecordingReader<R: BufRead> {
    input: R,
    header: Header,
    buffer: Vec<u8>,
    line: u64,
    skipped: u64,
    footer_is_last: bool,
    done: bool,
}

impl<R: BufRead> RecordingReader<R> {
    /// Reads the header. Fails if the input is not a recording of a known
    /// version.
    pub fn new(mut input: R) -> Result<Self, ReadError> {
        let mut buffer = Vec::new();
        if input
            .read_until(b'\n', &mut buffer)
            .map_err(ReadError::Io)?
            == 0
        {
            return Err(ReadError::NoHeader("the file is empty".to_owned()));
        }
        let header = match Record::from_line(&buffer) {
            Ok(Some(Record::Header(header))) => header,
            Ok(_) => {
                return Err(ReadError::NoHeader(
                    "the first line is not a header".to_owned(),
                ));
            }
            Err(LineError::UnknownVersion(version)) => {
                return Err(ReadError::UnknownVersion(version));
            }
            Err(LineError::Bad(reason)) => return Err(ReadError::NoHeader(reason)),
        };
        Ok(RecordingReader {
            input,
            header,
            buffer,
            line: 1,
            skipped: 0,
            footer_is_last: false,
            done: false,
        })
    }

    /// The header of the recording.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The number of lines skipped so far because their `type` is unknown.
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// True if the last record read is the footer. After the last item of the
    /// iterator, this says whether the recording ended cleanly.
    pub fn ended_cleanly(&self) -> bool {
        self.footer_is_last
    }
}

impl<R: BufRead> Iterator for RecordingReader<R> {
    type Item = Result<Record, ReadError>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.done {
            self.buffer.clear();
            match self.input.read_until(b'\n', &mut self.buffer) {
                Ok(0) => {
                    self.done = true;
                    return (!self.footer_is_last).then_some(Err(ReadError::NoFooter));
                }
                Ok(_) => self.line += 1,
                Err(error) => {
                    self.done = true;
                    return Some(Err(ReadError::Io(error)));
                }
            }
            let line = self.line;
            match Record::from_line(&self.buffer) {
                Ok(None) => self.skipped += 1,
                Ok(Some(Record::Header(_))) => {
                    let reason = "a second header".to_owned();
                    return Some(Err(ReadError::BadLine { line, reason }));
                }
                Ok(Some(record)) => {
                    self.footer_is_last = matches!(record, Record::Footer(_));
                    return Some(Ok(record));
                }
                Err(error) => {
                    self.footer_is_last = false;
                    // A line that is whole JSON but has no `\n` was not cut.
                    if !self.buffer.ends_with(b"\n")
                        && serde_json::from_slice::<IgnoredAny>(&self.buffer).is_err()
                    {
                        self.done = true;
                        return Some(Err(ReadError::CutLine { line }));
                    }
                    let reason = error.to_string();
                    return Some(Err(ReadError::BadLine { line, reason }));
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = r#"{"type":"header","format":"adsb-recorder","version":1,"started_unix_ms":0,"started_utc":"1970-01-01T00:00:00.000Z","tool":"test","profile":"generic","os":"none","sources":[]}"#;
    const EVENT: &str = r#"{"type":"event","t":1,"src":"udp:1","dir":"in","hex":"00"}"#;
    const FOOTER: &str = r#"{"type":"footer","t":2,"reason":"done","events":1,"bytes":1}"#;

    /// Each item as a short word, so that a whole file compares in one line.
    fn items(text: &str) -> Vec<String> {
        let reader = RecordingReader::new(text.as_bytes()).unwrap();
        reader
            .map(|item| match item {
                Ok(Record::Header(_)) => "header".to_owned(),
                Ok(Record::Event(_)) => "event".to_owned(),
                Ok(Record::Note(_)) => "note".to_owned(),
                Ok(Record::Footer(_)) => "footer".to_owned(),
                Err(ReadError::BadLine { line, .. }) => format!("bad {line}"),
                Err(ReadError::CutLine { line }) => format!("cut {line}"),
                Err(ReadError::NoFooter) => "no footer".to_owned(),
                Err(other) => panic!("{other}"),
            })
            .collect()
    }

    fn open(text: &str) -> ReadError {
        RecordingReader::new(text.as_bytes()).unwrap_err()
    }

    #[test]
    fn a_clean_file() {
        let text = format!("{HEADER}\n{EVENT}\n{FOOTER}\n");
        assert_eq!(items(&text), ["event", "footer"]);
        let mut reader = RecordingReader::new(text.as_bytes()).unwrap();
        assert_eq!(reader.header().tool, "test");
        assert!(!reader.ended_cleanly());
        assert_eq!(reader.by_ref().count(), 2);
        assert!(reader.ended_cleanly());
        assert!(reader.next().is_none());
    }

    #[test]
    fn unknown_fields_and_types() {
        let extra = EVENT.replacen('{', r#"{"added":true,"#, 1);
        let header = HEADER.replacen('{', r#"{"added":{"a":[1]},"#, 1);
        let text = format!("{header}\n{{\"type\":\"later\"}}\n{extra}\n{FOOTER}\n");
        let mut reader = RecordingReader::new(text.as_bytes()).unwrap();
        assert_eq!(reader.by_ref().filter(Result::is_ok).count(), 2);
        assert_eq!(reader.skipped(), 1);
        assert!(reader.ended_cleanly());
    }

    #[test]
    fn wrong_version_and_no_header() {
        let newer = HEADER.replace("\"version\":1", "\"version\":9");
        assert!(matches!(open(&newer), ReadError::UnknownVersion(9)));
        // A newer version may have other fields: the version still decides.
        let unlike = r#"{"type":"header","format":"adsb-recorder","version":2}"#;
        assert!(matches!(open(unlike), ReadError::UnknownVersion(2)));
        for text in [
            "",
            "\n",
            "hello\n",
            EVENT,
            r#"{"type":"later"}"#,
            &HEADER.replace("adsb-recorder", "other"),
        ] {
            assert!(matches!(open(text), ReadError::NoHeader(_)), "{text:?}");
        }
    }

    #[test]
    fn a_bad_line_in_the_middle() {
        let text = format!("{HEADER}\n{EVENT}\nnot json\n\n{EVENT}\n{HEADER}\n{FOOTER}\n");
        assert_eq!(
            items(&text),
            ["event", "bad 3", "bad 4", "event", "bad 6", "footer"]
        );
    }

    #[test]
    fn a_cut_last_line() {
        // Cut at every possible byte of the last line.
        for end in 1..EVENT.len() {
            let text = format!("{HEADER}\n{EVENT}\n{}", &EVENT[..end]);
            assert_eq!(items(&text), ["event", "cut 3"], "cut after {end}");
        }
    }

    #[test]
    fn a_whole_last_line_with_no_newline_is_not_cut() {
        let text = format!("{HEADER}\n{FOOTER}");
        assert_eq!(items(&text), ["footer"]);
        let text = format!("{HEADER}\n{EVENT}");
        assert_eq!(items(&text), ["event", "no footer"]);
        let text = format!("{HEADER}\n{{\"type\":\"event\"}}");
        assert_eq!(items(&text), ["bad 2", "no footer"]);
    }

    #[test]
    fn no_footer() {
        assert_eq!(items(&format!("{HEADER}\n")), ["no footer"]);
        assert_eq!(items(HEADER), ["no footer"]);
        // Lines after a footer mean that the footer was not the end.
        let text = format!("{HEADER}\n{FOOTER}\n{EVENT}\n");
        assert_eq!(items(&text), ["footer", "event", "no footer"]);
    }
}
