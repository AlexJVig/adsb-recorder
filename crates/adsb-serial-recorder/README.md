# ADS-B Serial Recorder

Records what an ADS-B receiver sends over a serial port or a USB serial
cable, byte for byte, with the time of each piece. It decodes nothing, and it
only reads: nothing is ever written to the port.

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

    cargo install adsb-serial-recorder
    adsbrec-serial --list
    adsbrec-serial /dev/cu.usbserial-0001 --baud 38400

Stop with Ctrl-C. The recording is one `.jsonl` file in the current folder.
`adsbrec-serial --help` says the rest. `--text` is for a port that sends
lines of text, such as NMEA.

When the port fails, for example when the cable is pulled, the recording goes
on and the port is opened again each 2 seconds.

## State

It has automatic tests against a simulated port. It has not run on a real
device.

## Notices

- A recording holds the receiver's position and the aircraft near it. Treat
  it as personal data, and read it before you give it to someone.
- This is a test tool. It is not for navigation, and no part of it is
  approved or certified by the FAA or by any maker of a receiver.
- It is not affiliated with any maker of a receiver or of an EFB app. Product
  names belong to their owners.

## License

MIT.

Its dependency `serialport` has the license MPL-2.0. A program built from it
and given to others must carry that notice.
