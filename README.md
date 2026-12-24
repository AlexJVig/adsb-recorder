# ADS-B Recorder

Records what an ADS-B receiver sends to an EFB app, byte for byte, with the
time of each piece. A recording can then be read again and again: to test an
EFB, to build a bridge, or to find why a receiver went silent.

It is a family of small Rust crates. You build only the ones you need.

| Crate | Title | What it does | Command |
|---|---|---|---|
| `adsb-recorder-core` | ADS-B Recorder Core | The recording file, the clock, the writer, the reader, the live status. No link code | none |
| `adsb-wifi-recorder` | ADS-B Wi-Fi Recorder | Records over Wi-Fi: UDP, WebSocket, HTTP | `adsbrec-wifi` |
| `adsb-serial-recorder` | ADS-B Serial Recorder | Records from a serial port or a USB serial cable | `adsbrec-serial` |
| `adsb-bluetooth-recorder` | ADS-B Bluetooth Recorder | Records Bluetooth LE notifications | `adsbrec-bluetooth` |

## What it is not

- It is not a sniffer. It sees only what the receiver sends to the computer
  that runs it, as an EFB app would.
- It is not a radio. It does not receive ADS-B from the air.
- It decodes nothing. It stores the bytes as they came.

## State of each crate

| Crate | Automatic tests | Tried on a real receiver |
|---|---|---|
| `adsb-recorder-core` | Yes | Not yet |
| `adsb-wifi-recorder` | Yes, against simulated receivers | Not yet |
| `adsb-serial-recorder` | Yes, against a simulated port | No |
| `adsb-bluetooth-recorder` | Only the parts with no radio. The code that talks to the radio has never run | No |

All of it was written and tested on a Mac. For Linux, the first three crates
are only checked to compile.

## Use

The crates are on crates.io. Install the command that you need:

    cargo install adsb-wifi-recorder
    adsbrec-wifi stratux

Or, from a copy of this repository, with no install:

    cargo run -p adsb-wifi-recorder -- stratux
    cargo run -p adsb-wifi-recorder -- sentry
    cargo run -p adsb-wifi-recorder -- generic --udp-port 4000
    cargo run -p adsb-serial-recorder -- /dev/cu.usbserial-0001 --baud 38400
    cargo run -p adsb-bluetooth-recorder -- --scan

Each command has `--help`. Stop a recording with Ctrl-C. The recording is one
`.jsonl` file in the current folder, and a file that exists is never written
over.

### Over Wi-Fi

1. Join the receiver's Wi-Fi network with the computer.
2. Close every EFB app on that computer: only one program can have UDP port
   4000.
3. Start the command. If the system asks whether the program may accept
   incoming connections, allow it: the data comes in as UDP.

What each profile reads, and what it sends:

- `stratux` reads UDP, two WebSockets and three status pages. It changes
  nothing on the Stratux. It does not ask for the Stratux's settings, because
  that page holds Wi-Fi passwords.
- `sentry` reads UDP, two WebSockets and two pages, and it makes **one
  change**: if the stream has no standard GDL 90 heartbeat, it turns on the
  Sentry's "Compatibility Mode", and turns it off again when the recording
  stops. `--no-switch` prevents the change. The facts about the Sentry are
  from a third party's notes and are not confirmed.
- `generic` only listens on UDP. It sends nothing.

When a receiver goes silent, the recorder says so on the screen and in the
file, and it keeps listening. A WebSocket that has died is connected again.
Nothing needs a restart.

### To build

Rust 1.98 or later: it is built and tested with 1.100, and checked to
compile with 1.98. No older version was tried. The core, Wi-Fi and serial
crates need nothing else. The Bluetooth crate needs nothing else on macOS; on Linux it needs the D-Bus
development package and `pkg-config`.

## Notices

- A recording holds the receiver's position and the aircraft near it. It can
  also hold what a receiver's status pages say, such as its name and its
  version. Treat it as personal data, and read it before you give it to
  someone. The repository ignores recordings.
- This is a test tool. It is not for navigation, and no part of it is
  approved or certified by the FAA or by any maker of a receiver.
- It is not affiliated with any maker of a receiver or of an EFB app. Product
  names belong to their owners.

## Documents

- [docs/DESIGN.md](docs/DESIGN.md): how the family is built, and its rules.
- [crates/adsb-recorder-core/FORMAT.md](crates/adsb-recorder-core/FORMAT.md):
  the recording file, version 1. It is in the core crate, so that the
  published crate has it.

## License

MIT. See [LICENSE](LICENSE).

The crates they depend on have their own licenses, all of which allow this
use. Two are not MIT or Apache-2.0: `serialport` (MPL-2.0), in the serial
crate, and `btleplug` (BSD-3-Clause), in the Bluetooth crate. A program built
from them and given to others must carry their notices.
