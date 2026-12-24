# ADS-B Recorder Core

The shared part of the ADS-B recorder family: the recording file, the clock,
the writer, the reader and the live status. It has no link code.

A recorder of this family stores what an ADS-B receiver sends to an EFB app,
byte for byte, with the time of each piece. It decodes nothing. A recording
can then be read again and again: to test an EFB, to build a bridge, or to
find why a receiver went silent.

Use this crate to read a recording, or to build a recorder for another link.

It is one crate of the ADS-B recorder family. You build only the ones you
need:

| Crate | What it does | Command |
|---|---|---|
| `adsb-recorder-core` | The recording file, the reader, the writer, the live status. No link code | none |
| `adsb-wifi-recorder` | Records over Wi-Fi: UDP, WebSocket, HTTP | `adsbrec-wifi` |
| `adsb-serial-recorder` | Records from a serial port or a USB serial cable | `adsbrec-serial` |
| `adsb-bluetooth-recorder` | Records Bluetooth LE notifications | `adsbrec-bluetooth` |

The source of the family and its design document are at
<https://github.com/AlexJVig/adsb-recorder>.

## The recording file

Version 1. One JSON object on each line (JSON Lines), UTF-8:

- A `header` line first: when the recording started, the tool, the profile,
  and the planned sources.
- An `event` line for each unit that arrived or was sent: `t` (nanoseconds
  since the start, from a clock that never jumps), `src` (such as `udp:4000`
  or `ws:/traffic`), `dir` (`in` or `out`), and the payload as `hex` or, for a
  text source, as `text`. A payload is never changed.
- A `note` line for what the recorder itself has to say, such as a source
  that went silent.
- A `footer` line last, with the counts. A file with no footer did not end
  cleanly: every whole line of it can still be read.

A reader ignores fields and line types that it does not know, and refuses a
version that it does not know.

The whole description is in `FORMAT.md` of this crate, and in its
documentation as the module `format`.

## Read a recording

```rust,no_run
use std::fs::File;
use std::io::BufReader;

use adsb_recorder_core::reader::RecordingReader;
use adsb_recorder_core::record::Record;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file = BufReader::new(File::open("adsb-stratux-20261223-180405Z.jsonl")?);
    let reader = RecordingReader::new(file)?;
    println!("recorded by {}", reader.header().tool);
    for record in reader {
        if let Record::Event(event) = record? {
            println!("{} ns  {}  {} bytes", event.t, event.src, event.payload.len());
        }
    }
    Ok(())
}
```

## State

It has automatic tests. No recorder of the family has run on a real receiver
yet.

## Notices

- A recording holds the receiver's position and the aircraft near it. Treat
  it as personal data, and read it before you give it to someone.
- This is a test tool. It is not for navigation, and no part of it is
  approved or certified by the FAA or by any maker of a receiver.
- It is not affiliated with any maker of a receiver or of an EFB app. Product
  names belong to their owners.

## License

MIT.
