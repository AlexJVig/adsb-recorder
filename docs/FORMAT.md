# The recording file, version 1

A recording is one UTF-8 text file. Each line is one JSON object, and each
line ends with `\n` (JSON Lines). The usual file name is
`adsb-<profile>-<YYYYMMDD>-<HHMMSS>Z.jsonl`, with the UTC time of the start.

Every line has a `type`: `header`, `event`, `note` or `footer`.

## The rules

1. The recorder never changes a payload. What the link gave is what the file
   holds.
2. One event is one unit as the link gave it: one UDP datagram, one WebSocket
   message, one HTTP request or answer, one read from a serial port, one
   Bluetooth notification.
3. An event's time is taken when the unit arrives, not when it is written.
4. A reader ignores fields that it does not know, and lines with a `type`
   that it does not know. A reader refuses a `version` that it does not know.
5. A new way to receive adds new `src` labels and nothing else.
6. Lines are in the order in which they were written. That is close to the
   order of time, but two sources can cross by a small amount. A reader that
   needs the exact order sorts by `t`.

## Line 1: the header

```json
{"type":"header","format":"adsb-recorder","version":1,"started_unix_ms":1798049045123,"started_utc":"2026-12-23T18:04:05.123Z","tool":"adsb-wifi-recorder 0.1.0","profile":"stratux","os":"macos","sources":["udp:4000","ws:/traffic","ws:/status"],"meta":{"host":"192.168.10.1"}}
```

| Field | Type | Meaning |
|---|---|---|
| `format` | string | Always `adsb-recorder` |
| `version` | integer | The version of this document: 1 |
| `started_unix_ms` | integer | The wall-clock time of the start, in milliseconds since 1970 UTC |
| `started_utc` | string | The same time as text, RFC 3339, UTC, with milliseconds |
| `tool` | string | The crate and its version |
| `profile` | string | The device profile, or how the link was chosen |
| `os` | string | The operating system of the recorder (`std::env::consts::OS`) |
| `sources` | list of strings | The `src` labels that the recorder planned at the start. More can appear later |
| `meta` | object of strings | Optional. Small facts for a person, such as the receiver's address |

The Wi-Fi crate lists its `udp:`, `ws:` and `http:GET` labels in `sources`.
The label of a request that it sends only when it is needed, such as the
Sentry's `http:POST`, is not in the list: it appears if it is sent.

The wall clock is used for the header only. A computer on a receiver's Wi-Fi
often has no internet, and its clock can be wrong: the times of the events do
not depend on it.

## An event

```json
{"type":"event","t":1234567890,"src":"udp:4000","dir":"in","peer":"192.168.10.1:41234","hex":"7e008141dbd00802b38b7e"}
{"type":"event","t":1300000000,"src":"ws:/traffic","dir":"in","text":"{\"Icao_addr\":10560325}"}
```

| Field | Type | Meaning |
|---|---|---|
| `t` | integer | Nanoseconds since the start, from a clock that never goes back |
| `src` | string | Where the payload came from: `<kind>:<detail>` |
| `dir` | string | `in`: from the receiver. `out`: sent by the recorder to the receiver |
| `peer` | string | Optional. The other end, such as `192.168.10.1:41234` |
| `hex` | string | The payload as lowercase hexadecimal, two characters for each byte |
| `text` | string | The payload as text |

An event has `hex` or `text`, never the two. `text` is used only when the
payload is valid UTF-8 and the source is a text source (a WebSocket text
message, an HTTP exchange, a serial port opened as text). The bytes are then
exactly the UTF-8 encoding of the string, so nothing is lost. All other
payloads use `hex`. An empty payload is `"hex":""`.

### The `src` labels

| Label | Unit | From |
|---|---|---|
| `udp:<port>` | One datagram | Wi-Fi crate |
| `ws:<path>` | One WebSocket message | Wi-Fi crate |
| `http:<METHOD> <path>` | `out`: the request as sent. `in`: the complete answer, with its headers | Wi-Fi crate |
| `serial:<device>` | One read from the port | Serial crate |
| `ble:<service uuid>/<characteristic uuid>` | One notification or indication | Bluetooth crate |

## A note

A note is the recorder's own remark: a connection that opened or closed, a
silence, an error, an action that it took.

```json
{"type":"note","t":5000000000,"level":"warn","src":"udp:4000","note":"no data for 5 s"}
```

| Field | Type | Meaning |
|---|---|---|
| `t` | integer | Nanoseconds since the start |
| `level` | string | `info` or `warn` |
| `src` | string | Optional. The source that the note is about |
| `note` | string | The remark, for a person |

## The last line: the footer

```json
{"type":"footer","t":3600000000000,"reason":"stopped by the user","events":1234567,"bytes":98765432}
```

| Field | Type | Meaning |
|---|---|---|
| `t` | integer | Nanoseconds since the start |
| `reason` | string | Why the recording ended |
| `events` | integer | The number of event lines |
| `bytes` | integer | The sum of the payload sizes of all events, in bytes |

A file with no footer did not end cleanly, and its last line can be cut. A
reader gives all complete lines and then says that the file was cut.

## Privacy

A recording holds the receiver's position and the aircraft near it. Treat it
as personal data.
