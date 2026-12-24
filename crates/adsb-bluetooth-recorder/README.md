# ADS-B Bluetooth Recorder

Records what an ADS-B receiver sends as Bluetooth LE notifications, byte for
byte, with the time of each piece. It decodes nothing, and it writes to no
characteristic of the device.

**It has never run against a radio.** Only the parts that need no radio have
tests. Take it as a first version to try, not as a tool that is known to
work.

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

## Use

    cargo install adsb-bluetooth-recorder
    adsbrec-bluetooth --scan
    adsbrec-bluetooth "<name or id>"

Stop with Ctrl-C. The recording is one `.jsonl` file in the current folder.
`adsbrec-bluetooth --help` says the rest.

On macOS the terminal app needs the permission to use Bluetooth: System
Settings, Privacy & Security, Bluetooth.

## To build

On macOS it needs nothing but Rust. On Linux it needs the D-Bus development
package and `pkg-config`, because the Bluetooth library talks to BlueZ
through D-Bus.

## Notices

- A recording holds the receiver's position and the aircraft near it. Treat
  it as personal data, and read it before you give it to someone.
- This is a test tool. It is not for navigation, and no part of it is
  approved or certified by the FAA or by any maker of a receiver.
- It is not affiliated with any maker of a receiver or of an EFB app. Product
  names belong to their owners.

## License

MIT.

Its dependency `btleplug` has the license BSD-3-Clause. A program built from
it and given to others must carry that notice.
