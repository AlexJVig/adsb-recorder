# ADS-B Wi-Fi Recorder

Records what an ADS-B receiver sends to an EFB app over Wi-Fi, byte for byte,
with the time of each piece: UDP, WebSocket and HTTP. It decodes nothing.

It is not a sniffer: it sees only what the receiver sends to the computer
that runs it, as an EFB app would. It is not a radio.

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

    cargo install adsb-wifi-recorder
    adsbrec-wifi stratux
    adsbrec-wifi sentry
    adsbrec-wifi generic --udp-port 4000

1. Join the receiver's Wi-Fi network with the computer.
2. Close every EFB app on that computer: only one program can have UDP port
   4000.
3. Start the command. If the system asks whether the program may accept
   incoming connections, allow it: the data comes in as UDP.

Stop with Ctrl-C. The recording is one `.jsonl` file in the current folder.
`adsbrec-wifi --help` says the rest.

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

## State

It has automatic tests against simulated receivers. It has not run on a real
receiver yet.

## Notices

- A recording holds the receiver's position and the aircraft near it. Treat
  it as personal data, and read it before you give it to someone.
- This is a test tool. It is not for navigation, and no part of it is
  approved or certified by the FAA or by any maker of a receiver.
- It is not affiliated with any maker of a receiver or of an EFB app. Product
  names belong to their owners.

## License

MIT.
