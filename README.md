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
| `adsb-bluetooth-recorder` | Only the parts with no radio | No |

## Use

    cargo run -p adsb-wifi-recorder -- stratux
    cargo run -p adsb-wifi-recorder -- sentry
    cargo run -p adsb-wifi-recorder -- generic --udp-port 4000
    cargo run -p adsb-serial-recorder -- /dev/tty.usbserial-0001 --baud 38400
    cargo run -p adsb-bluetooth-recorder -- --scan

Each command has `--help`. Stop a recording with Ctrl-C.

## Notices

- A recording holds the receiver's position and the aircraft near it. Treat
  it as personal data. The repository ignores recordings.
- This is a test tool. It is not for navigation, and no part of it is
  approved or certified by the FAA or by any maker of a receiver.
- It is not affiliated with any maker of a receiver or of an EFB app. Product
  names belong to their owners.

## Documents

- [docs/DESIGN.md](docs/DESIGN.md): how the family is built, and its rules.
- [docs/FORMAT.md](docs/FORMAT.md): the recording file, version 1.

## License

Not chosen yet. Until then, all rights are reserved and nothing is published.
