//! The lines of a recording file, version 1. See `docs/FORMAT.md`.

use std::collections::BTreeMap;
use std::fmt;
use std::io;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The `format` field of every header.
pub const FORMAT_NAME: &str = "adsb-recorder";

/// The version of the file format that this library writes and reads.
pub const FORMAT_VERSION: u64 = 1;

/// Which way a payload went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// From the receiver.
    In,
    /// Sent by the recorder to the receiver.
    Out,
}

/// How serious a note is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Something that happened.
    Info,
    /// Something that a person should look at.
    Warn,
}

/// What one event carries, exactly as the link gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    /// Any bytes. Written as `hex`.
    Bytes(Vec<u8>),
    /// Valid UTF-8 from a text source. Written as `text`.
    Text(String),
}

impl Payload {
    /// Makes `Text` if the bytes are valid UTF-8, else `Bytes`. Use it only for
    /// text sources. No byte changes in either case.
    pub fn text_or_bytes(bytes: Vec<u8>) -> Payload {
        match String::from_utf8(bytes) {
            Ok(text) => Payload::Text(text),
            Err(not_text) => Payload::Bytes(not_text.into_bytes()),
        }
    }

    /// The payload as bytes. For `Text`, this is its UTF-8 encoding.
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Payload::Bytes(bytes) => bytes,
            Payload::Text(text) => text.as_bytes(),
        }
    }

    /// The payload as owned bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Payload::Bytes(bytes) => bytes,
            Payload::Text(text) => text.into_bytes(),
        }
    }

    /// The size of the payload in bytes. This is not the size of its hex text.
    pub fn len(&self) -> usize {
        self.as_bytes().len()
    }

    /// True if the payload has no byte.
    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }
}

/// The first line of a recording. The `format` and `version` fields are not
/// here: they are always [`FORMAT_NAME`] and [`FORMAT_VERSION`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// The wall-clock time of the start, in milliseconds since 1970 UTC.
    pub started_unix_ms: u64,
    /// The same time as RFC 3339 text.
    pub started_utc: String,
    /// The crate and its version.
    pub tool: String,
    /// The device profile, or how the link was chosen.
    pub profile: String,
    /// The operating system of the recorder.
    pub os: String,
    /// The `src` labels that the recorder planned at the start.
    pub sources: Vec<String>,
    /// Small facts for a person. Not written when empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, String>,
}

/// One unit as the link gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// Nanoseconds since the start.
    pub t: u64,
    /// Where the payload came from: `<kind>:<detail>`.
    pub src: String,
    /// Which way the payload went.
    pub dir: Direction,
    /// The other end, such as `192.168.10.1:41234`.
    pub peer: Option<String>,
    /// The bytes themselves.
    pub payload: Payload,
}

/// The recorder's own remark.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// Nanoseconds since the start.
    pub t: u64,
    /// How serious the remark is.
    pub level: Level,
    /// The source that the remark is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    /// The remark, for a person.
    pub note: String,
}

/// The last line of a recording that ended cleanly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Footer {
    /// Nanoseconds since the start.
    pub t: u64,
    /// Why the recording ended.
    pub reason: String,
    /// The number of event lines.
    pub events: u64,
    /// The sum of the payload sizes of all events, in bytes.
    pub bytes: u64,
}

/// One line of a recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    /// The first line.
    Header(Header),
    /// A unit from or to the receiver.
    Event(Event),
    /// A remark of the recorder.
    Note(Note),
    /// The last line.
    Footer(Footer),
}

/// Why a line could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineError {
    /// The line is not a JSON object with the fields that its type needs.
    Bad(String),
    /// The line is a header of a version that this library does not know.
    UnknownVersion(u64),
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LineError::Bad(reason) => f.write_str(reason),
            LineError::UnknownVersion(version) => {
                write!(f, "unknown version {version} of the recording format")
            }
        }
    }
}

impl std::error::Error for LineError {}

impl Record {
    /// The record as one line of JSON, without the `\n` that ends it in a file.
    pub fn to_line(&self) -> io::Result<String> {
        let mut out = Vec::new();
        match self {
            Record::Header(header) => header_json(&mut out, header)?,
            Record::Event(event) => event_json(&mut out, event)?,
            Record::Note(note) => note_json(&mut out, note)?,
            Record::Footer(footer) => footer_json(&mut out, footer)?,
        }
        String::from_utf8(out).map_err(io::Error::other)
    }

    /// Reads one line, with or without its `\n`.
    ///
    /// Gives `None` for a line with a `type` that this library does not know.
    /// Fields that it does not know are ignored.
    pub fn from_line(line: &[u8]) -> Result<Option<Record>, LineError> {
        // serde would also take a JSON array for a struct.
        if line.trim_ascii_start().first() != Some(&b'{') {
            return Err(LineError::Bad("not a JSON object".to_owned()));
        }
        let Kind { kind } = parse(line)?;
        let record = match kind.as_str() {
            "header" => {
                check_header(line)?;
                Record::Header(parse(line)?)
            }
            "event" => Record::Event(parse::<EventIn>(line)?.into_event()?),
            "note" => Record::Note(parse(line)?),
            "footer" => Record::Footer(parse(line)?),
            _ => return Ok(None),
        };
        Ok(Some(record))
    }
}

#[derive(Deserialize)]
struct Kind {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct HeaderKind {
    format: String,
    version: u64,
}

#[derive(Deserialize)]
struct EventIn {
    t: u64,
    src: String,
    dir: Direction,
    peer: Option<String>,
    hex: Option<String>,
    text: Option<String>,
}

impl EventIn {
    fn into_event(self) -> Result<Event, LineError> {
        let payload = match (self.hex, self.text) {
            (Some(hex), None) => Payload::Bytes(from_hex(&hex)?),
            (None, Some(text)) => Payload::Text(text),
            (Some(_), Some(_)) => {
                return Err(LineError::Bad("an event with both hex and text".to_owned()));
            }
            (None, None) => {
                return Err(LineError::Bad(
                    "an event with neither hex nor text".to_owned(),
                ));
            }
        };
        Ok(Event {
            t: self.t,
            src: self.src,
            dir: self.dir,
            peer: self.peer,
            payload,
        })
    }
}

fn parse<T: DeserializeOwned>(line: &[u8]) -> Result<T, LineError> {
    serde_json::from_slice(line).map_err(|error| {
        // serde_json counts inside this one line, which would read as a line
        // number of the file.
        LineError::Bad(
            error
                .to_string()
                .replace(" at line 1 column ", " at column "),
        )
    })
}

fn check_header(line: &[u8]) -> Result<(), LineError> {
    let HeaderKind { format, version } = parse(line)?;
    if format != FORMAT_NAME {
        return Err(LineError::Bad(format!(
            "the format is {format:?}, not {FORMAT_NAME:?}"
        )));
    }
    if version != FORMAT_VERSION {
        return Err(LineError::UnknownVersion(version));
    }
    Ok(())
}

// The field order of these structs is the key order of a line in the file.

#[derive(Serialize)]
struct HeaderOut<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    format: &'static str,
    version: u64,
    #[serde(flatten)]
    header: &'a Header,
}

#[derive(Serialize)]
struct EventOut<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    t: u64,
    src: &'a str,
    dir: Direction,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
}

#[derive(Serialize)]
struct Tagged<'a, T> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(flatten)]
    body: &'a T,
}

pub(crate) fn header_json(out: &mut Vec<u8>, header: &Header) -> io::Result<()> {
    let line = HeaderOut {
        kind: "header",
        format: FORMAT_NAME,
        version: FORMAT_VERSION,
        header,
    };
    Ok(serde_json::to_writer(out, &line)?)
}

pub(crate) fn event_json(out: &mut Vec<u8>, event: &Event) -> io::Result<()> {
    let (hex, text) = match &event.payload {
        Payload::Bytes(bytes) => (Some(to_hex(bytes)), None),
        Payload::Text(text) => (None, Some(text.as_str())),
    };
    let line = EventOut {
        kind: "event",
        t: event.t,
        src: &event.src,
        dir: event.dir,
        peer: event.peer.as_deref(),
        hex,
        text,
    };
    Ok(serde_json::to_writer(out, &line)?)
}

pub(crate) fn note_json(out: &mut Vec<u8>, note: &Note) -> io::Result<()> {
    let line = Tagged {
        kind: "note",
        body: note,
    };
    Ok(serde_json::to_writer(out, &line)?)
}

pub(crate) fn footer_json(out: &mut Vec<u8>, footer: &Footer) -> io::Result<()> {
    let line = Tagged {
        kind: "footer",
        body: footer,
    };
    Ok(serde_json::to_writer(out, &line)?)
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

fn from_hex(hex: &str) -> Result<Vec<u8>, LineError> {
    let digit = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(LineError::Bad(
            "hex has a character that is not a hex digit".to_owned(),
        )),
    };
    let (pairs, odd) = hex.as_bytes().as_chunks::<2>();
    if !odd.is_empty() {
        return Err(LineError::Bad(
            "hex has an odd number of characters".to_owned(),
        ));
    }
    pairs
        .iter()
        .map(|&[high, low]| Ok(digit(high)? << 4 | digit(low)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Record {
        Record::from_line(line.as_bytes()).unwrap().unwrap()
    }

    fn reason(line: &str) -> String {
        Record::from_line(line.as_bytes()).unwrap_err().to_string()
    }

    /// The lines of docs/FORMAT.md, character for character.
    const HEADER: &str = r#"{"type":"header","format":"adsb-recorder","version":1,"started_unix_ms":1798049045123,"started_utc":"2026-12-23T18:04:05.123Z","tool":"adsb-wifi-recorder 0.1.0","profile":"stratux","os":"macos","sources":["udp:4000","ws:/traffic","ws:/status"],"meta":{"host":"192.168.10.1"}}"#;
    const EVENT_HEX: &str = r#"{"type":"event","t":1234567890,"src":"udp:4000","dir":"in","peer":"192.168.10.1:41234","hex":"7e008141dbd00802b38b7e"}"#;
    const EVENT_TEXT: &str = r#"{"type":"event","t":1300000000,"src":"ws:/traffic","dir":"in","text":"{\"Icao_addr\":10560325}"}"#;
    const NOTE: &str = r#"{"type":"note","t":5000000000,"level":"warn","src":"udp:4000","note":"no data for 5 s"}"#;
    const FOOTER: &str = r#"{"type":"footer","t":3600000000000,"reason":"stopped by the user","events":1234567,"bytes":98765432}"#;

    #[test]
    fn the_examples_of_the_format_document_are_read_and_written_the_same() {
        for line in [HEADER, EVENT_HEX, EVENT_TEXT, NOTE, FOOTER] {
            assert_eq!(read(line).to_line().unwrap(), line);
        }
        let Record::Event(event) = read(EVENT_HEX) else {
            panic!("not an event");
        };
        assert_eq!(event.dir, Direction::In);
        assert_eq!(event.peer.as_deref(), Some("192.168.10.1:41234"));
        assert_eq!(
            event.payload.as_bytes(),
            [
                0x7e, 0x00, 0x81, 0x41, 0xdb, 0xd0, 0x08, 0x02, 0xb3, 0x8b, 0x7e
            ]
        );
        let Record::Event(event) = read(EVENT_TEXT) else {
            panic!("not an event");
        };
        assert_eq!(
            event.payload,
            Payload::Text(r#"{"Icao_addr":10560325}"#.to_owned())
        );
    }

    #[test]
    fn absent_optional_fields_are_left_out() {
        let note = Record::Note(Note {
            t: 1,
            level: Level::Info,
            src: None,
            note: "started".to_owned(),
        });
        assert_eq!(
            note.to_line().unwrap(),
            r#"{"type":"note","t":1,"level":"info","note":"started"}"#
        );
        let event = Record::Event(Event {
            t: 2,
            src: "serial:/dev/x".to_owned(),
            dir: Direction::Out,
            peer: None,
            payload: Payload::Bytes(Vec::new()),
        });
        assert_eq!(
            event.to_line().unwrap(),
            r#"{"type":"event","t":2,"src":"serial:/dev/x","dir":"out","hex":""}"#
        );
        let Record::Header(mut header) = read(HEADER) else {
            panic!("not a header");
        };
        header.meta.clear();
        let line = Record::Header(header.clone()).to_line().unwrap();
        assert!(!line.contains("meta") && !line.contains("null"), "{line}");
        assert_eq!(read(&line), Record::Header(header));
    }

    #[test]
    fn uppercase_hex_is_read_and_unknown_fields_are_ignored() {
        let record = read(
            r#"{"new":[1,{"a":2}],"type":"event","t":0,"src":"udp:1","dir":"in","hex":"7EAbcD"}"#,
        );
        let Record::Event(event) = record else {
            panic!("not an event");
        };
        assert_eq!(event.payload.as_bytes(), [0x7e, 0xab, 0xcd]);
    }

    #[test]
    fn a_bad_line_says_why() {
        let start = r#"{"type":"event","t":0,"src":"udp:1","dir":"in""#;
        assert!(reason(&format!(r#"{start},"hex":"00","text":"a"}}"#)).contains("both"));
        assert!(reason(&format!("{start}}}")).contains("neither"));
        assert!(reason(&format!(r#"{start},"hex":"0"}}"#)).contains("odd"));
        assert!(reason(&format!(r#"{start},"hex":"0g"}}"#)).contains("hex digit"));
        // Two bytes of one character must not pass as two digits.
        assert!(reason(&format!(r#"{start},"hex":"é"}}"#)).contains("hex digit"));
        assert!(reason(r#"["event"]"#).contains("not a JSON object"));
        assert!(reason("").contains("not a JSON object"));
        assert!(reason(r#"{"t":0}"#).contains("type"));
        let missing = reason(r#"{"type":"footer","t":0}"#);
        assert!(missing.contains("reason"), "{missing}");
        assert!(!missing.contains("line 1"), "{missing}");
        assert!(Record::from_line(b"{\"type\":\"note\",\"note\":\"\xff\"}").is_err());
    }

    #[test]
    fn unknown_types_give_nothing() {
        assert_eq!(Record::from_line(br#"{"type":"mystery","x":1}"#), Ok(None));
    }

    #[test]
    fn header_of_another_format_or_version_is_refused() {
        let other = HEADER.replace("adsb-recorder\"", "other\"");
        assert!(reason(&other).contains("format"));
        let newer = HEADER.replace("\"version\":1", "\"version\":2");
        assert_eq!(
            Record::from_line(newer.as_bytes()),
            Err(LineError::UnknownVersion(2))
        );
    }

    #[test]
    fn text_or_bytes_keeps_every_byte() {
        assert_eq!(
            Payload::text_or_bytes(b"a\r\n".to_vec()),
            Payload::Text("a\r\n".to_owned())
        );
        let not_text = vec![b'a', 0xff, 0x00];
        assert_eq!(
            Payload::text_or_bytes(not_text.clone()),
            Payload::Bytes(not_text)
        );
    }
}
