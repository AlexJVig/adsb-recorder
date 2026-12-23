//! Finds GDL 90 frames in a byte stream, for the live status only. Nothing here
//! changes what is stored.
//!
//! A frame is a message ID, a payload and a CRC of two bytes, between two flag
//! bytes. Inside a frame, a flag byte or an escape byte is sent as the escape
//! byte followed by the byte XOR `0x20`.
//!
//! The framing, the byte stuffing and the CRC are those of the FAA's public
//! "GDL 90 Data Interface Specification", 560-1058-00 Rev A, section 2.2. The
//! CRC code here was compared with the C code of its section 2.2.3 on
//! 2026-12-23, and the heartbeat in the tests is the example of its section
//! 2.2.4.

/// The byte at the start and at the end of a frame.
pub const FLAG: u8 = 0x7e;

/// The byte that says that the next byte is stuffed.
pub const ESCAPE: u8 = 0x7d;

/// A stuffed byte is the real byte XOR this.
const ESCAPE_XOR: u8 = 0x20;

/// The longest frame that is taken, in bytes after un-stuffing, the CRC
/// included. A longer one is bad.
pub const MAX_FRAME_LEN: usize = 4096;

/// The message ID of the heartbeat.
pub const HEARTBEAT_ID: u8 = 0x00;

const CRC_TABLE: [u16; 256] = crc_table();

const fn crc_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = (index as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            let feedback = if crc & 0x8000 != 0 { 0x1021 } else { 0 };
            crc = (crc << 1) ^ feedback;
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
}

/// The CRC of a message (the message ID and the payload, not stuffed). In a
/// frame it follows the message, least significant byte first.
pub fn crc16(message: &[u8]) -> u16 {
    // This is not CRC-16/XMODEM: the data byte goes in after the table step.
    message.iter().fold(0, |crc, &byte| {
        CRC_TABLE[usize::from(crc >> 8)] ^ (crc << 8) ^ u16::from(byte)
    })
}

/// Makes the bytes of one frame from a message (the message ID and the
/// payload): adds the CRC, stuffs, and puts a flag at each end. A simulated
/// receiver needs it.
pub fn encode_frame(message: &[u8]) -> Vec<u8> {
    let crc = crc16(message).to_le_bytes();
    let mut frame = vec![FLAG];
    for &byte in message.iter().chain(&crc) {
        if byte == FLAG || byte == ESCAPE {
            frame.extend([ESCAPE, byte ^ ESCAPE_XOR]);
        } else {
            frame.push(byte);
        }
    }
    frame.push(FLAG);
    frame
}

/// What is known about one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The first byte after un-stuffing. `None` only when a frame has no byte
    /// at all, only a lone escape byte. Trust it only if `crc_ok` is true.
    pub message_id: Option<u8>,
    /// True if the frame is whole and its CRC is right. A frame with `false`
    /// is a bad frame.
    pub crc_ok: bool,
    /// The number of bytes between the flags after un-stuffing, the two CRC
    /// bytes included.
    pub len: usize,
}

/// Splits a byte stream into frames. The stream can come in chunks of any size.
#[derive(Debug, Default)]
pub struct Splitter {
    frame: Vec<u8>,
    in_frame: bool,
    escaped: bool,
}

impl Splitter {
    /// A splitter that has seen no byte yet.
    pub fn new() -> Splitter {
        Splitter::default()
    }

    /// Takes the next bytes of the stream and gives the frames that they end.
    /// Bytes before the first flag are ignored. Flags with nothing between them
    /// give nothing.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Frame> {
        let mut frames = Vec::new();
        for &byte in chunk {
            if byte == FLAG {
                if let Some((message_id, len)) = self.partial() {
                    let crc_ok = !self.escaped && crc_is_good(&self.frame);
                    frames.push(Frame {
                        message_id,
                        crc_ok,
                        len,
                    });
                    self.clear();
                }
                self.in_frame = true;
                continue;
            }
            if !self.in_frame {
                continue;
            }
            if self.escaped {
                self.escaped = false;
                self.frame.push(byte ^ ESCAPE_XOR);
            } else if byte == ESCAPE {
                self.escaped = true;
                continue;
            } else {
                self.frame.push(byte);
            }
            if self.frame.len() > MAX_FRAME_LEN {
                // Told at once: a stream that has lost its flags must not grow
                // the buffer, and may never send the closing flag.
                frames.push(Frame {
                    message_id: self.frame.first().copied(),
                    crc_ok: false,
                    len: self.frame.len(),
                });
                self.clear();
                self.in_frame = false;
            }
        }
        frames
    }

    /// Forgets the frame that is being read. Call it at the end of a datagram,
    /// because a frame does not go from one datagram into the next. Gives the
    /// cut frame, as a bad frame, if there was one.
    pub fn reset(&mut self) -> Option<Frame> {
        let cut = self.partial().map(|(message_id, len)| Frame {
            message_id,
            crc_ok: false,
            len,
        });
        self.clear();
        self.in_frame = false;
        cut
    }

    /// The first byte and the length of the frame being read, if it has begun.
    fn partial(&self) -> Option<(Option<u8>, usize)> {
        let begun = !self.frame.is_empty() || self.escaped;
        begun.then(|| (self.frame.first().copied(), self.frame.len()))
    }

    fn clear(&mut self) {
        self.frame.clear();
        self.escaped = false;
    }
}

fn crc_is_good(frame: &[u8]) -> bool {
    match frame.split_last_chunk::<2>() {
        Some((message, crc)) => !message.is_empty() && crc16(message).to_le_bytes() == *crc,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The heartbeat example of the GDL 90 document, section 2.2.4.
    const HEARTBEAT: [u8; 11] = [
        0x7e, 0x00, 0x81, 0x41, 0xdb, 0xd0, 0x08, 0x02, 0xb3, 0x8b, 0x7e,
    ];

    fn good(message_id: u8, len: usize) -> Frame {
        Frame {
            message_id: Some(message_id),
            crc_ok: true,
            len,
        }
    }

    #[test]
    fn the_example_heartbeat() {
        assert_eq!(crc16(&HEARTBEAT[1..8]), 0x8bb3);
        assert_eq!(encode_frame(&HEARTBEAT[1..8]), HEARTBEAT);
        assert_eq!(Splitter::new().push(&HEARTBEAT), [good(0x00, 9)]);
    }

    #[test]
    fn stuffed_bytes() {
        let message = [0x14, FLAG, ESCAPE, 0x5e, ESCAPE, FLAG, FLAG];
        let frame = encode_frame(&message);
        let inside = &frame[1..frame.len() - 1];
        assert!(!inside.contains(&FLAG));
        assert!(inside.windows(2).any(|w| w == [ESCAPE, 0x5e]));
        assert!(inside.windows(2).any(|w| w == [ESCAPE, 0x5d]));
        assert_eq!(
            Splitter::new().push(&frame),
            [good(0x14, message.len() + 2)]
        );
    }

    #[test]
    fn a_stuffed_crc_byte() {
        // Every message ID and one byte: many of these CRCs hold 7E or 7D.
        let mut stuffed_crc = 0;
        for id in 0..=255u8 {
            for byte in 0..=255u8 {
                let message = [id, byte];
                if crc16(&message)
                    .to_le_bytes()
                    .iter()
                    .any(|&b| b == FLAG || b == ESCAPE)
                {
                    stuffed_crc += 1;
                    assert_eq!(Splitter::new().push(&encode_frame(&message)), [good(id, 4)]);
                }
            }
        }
        assert!(stuffed_crc > 0);
    }

    #[test]
    fn chunks_cut_anywhere() {
        let mut stream = encode_frame(&[0x0a, FLAG, ESCAPE, 1]);
        stream.extend(HEARTBEAT);
        let expected = [good(0x0a, 6), good(0x00, 9)];
        for first in 0..=stream.len() {
            for second in first..=stream.len() {
                let mut splitter = Splitter::new();
                let mut frames = splitter.push(&stream[..first]);
                frames.extend(splitter.push(&stream[first..second]));
                frames.extend(splitter.push(&stream[second..]));
                assert_eq!(frames, expected, "cut at {first} and {second}");
            }
        }
    }

    #[test]
    fn several_frames_shared_flags_and_garbage_at_the_start() {
        let mut stream = vec![0x00, 0x81, 0x02];
        stream.extend([FLAG, FLAG, FLAG]);
        stream.extend(HEARTBEAT);
        // The next frame uses the closing flag of the one before it.
        stream.extend(&encode_frame(&[0x14, 1, 2])[1..]);
        stream.extend([FLAG, FLAG]);
        assert_eq!(
            Splitter::new().push(&stream),
            [good(0x00, 9), good(0x14, 5)]
        );
    }

    #[test]
    fn bad_crc_and_frames_that_are_too_short() {
        let mut broken = HEARTBEAT;
        broken[3] ^= 1;
        let frames = Splitter::new().push(&broken);
        assert_eq!(
            frames,
            [Frame {
                message_id: Some(0),
                crc_ok: false,
                len: 9
            }]
        );
        // Two bytes can be the CRC of an empty message, but that has no ID.
        let frames = Splitter::new().push(&[FLAG, 0, 0, FLAG, 9, FLAG, ESCAPE, FLAG]);
        assert_eq!(frames.len(), 3);
        assert!(frames.iter().all(|f| !f.crc_ok));
        assert_eq!(frames[2].message_id, None);
        // A good frame that ends in a lone escape was aborted.
        let mut aborted = HEARTBEAT.to_vec();
        aborted.insert(10, ESCAPE);
        assert!(!Splitter::new().push(&aborted)[0].crc_ok);
    }

    #[test]
    fn the_length_guard() {
        let longest = vec![1; MAX_FRAME_LEN - 2];
        assert_eq!(
            Splitter::new().push(&encode_frame(&longest)),
            [good(1, MAX_FRAME_LEN)]
        );

        let mut splitter = Splitter::new();
        let mut stream = vec![FLAG];
        stream.extend(vec![1; 3 * MAX_FRAME_LEN]);
        // One bad frame, told before any closing flag, and no more for the rest.
        assert_eq!(
            splitter.push(&stream),
            [Frame {
                message_id: Some(1),
                crc_ok: false,
                len: MAX_FRAME_LEN + 1
            }]
        );
        assert_eq!(splitter.push(&HEARTBEAT), [good(0x00, 9)]);
    }

    #[test]
    fn reset_forgets_a_cut_frame() {
        let mut splitter = Splitter::new();
        assert!(splitter.push(&HEARTBEAT[..5]).is_empty());
        let cut = splitter.reset().unwrap();
        assert_eq!((cut.message_id, cut.crc_ok, cut.len), (Some(0), false, 4));
        // The rest of the old frame is now garbage before the first flag.
        assert!(splitter.push(&HEARTBEAT[5..]).is_empty());
        assert_eq!(splitter.reset(), None);
        assert_eq!(splitter.push(&HEARTBEAT), [good(0x00, 9)]);
        assert_eq!(splitter.reset(), None);
    }
}
