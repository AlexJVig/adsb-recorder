# Design

## Purpose

To record what an ADS-B receiver sends to an EFB app, byte for byte, with the
time of each piece, into one file that can be read again. See
[FORMAT.md](FORMAT.md) for the file.

## Rules

1. **Raw bytes, no decoding.** The recorder never changes a payload and never
   decides what it means. A decoder's error can then never spoil a recording.
   The one exception is for display only: the live status counts GDL 90
   message types, and it never touches what is stored.
2. **A family of small crates.** The core has no link code. Each way to
   receive is its own crate, with its own dependencies. A person who wants
   only Wi-Fi never builds the Bluetooth code.
3. **Read, do not change.** A recorder sends nothing to a receiver, with one
   named exception for each profile, written in this document. It never calls
   a receiver's commands to restart, shut down, update or configure.
4. **Say clearly what you see.** The computer on a receiver's Wi-Fi has no
   internet, and the person may be alone with the tool. The status line shows
   what arrives, and an alarm says at once when a source goes silent.
5. **Lose one second at most.** The file is written and synced to the disk
   each second. A crash or a pulled power cable loses no more than that.
6. **Few dependencies, all pure Rust to build.** Each dependency is named in
   this document with its reason. No dependency may need a C compiler or a C
   library to be installed. Our own code has no `unsafe`.

## The crates

```
adsb-recorder/                 one Cargo workspace
  crates/
    adsb-recorder-core/        lib: no link code
    adsb-wifi-recorder/        lib + bin adsbrec-wifi
    adsb-serial-recorder/      lib + bin adsbrec-serial
    adsb-bluetooth-recorder/   lib + bin adsbrec-bluetooth
```

A link crate depends on the core and on nothing else in the family.

## How a recording runs

```
 source threads (in a link crate)          core
 ┌──────────────┐
 │ UDP listener │──┐
 ├──────────────┤  │   Sink::event()        ┌─────────┐   ┌────────────────┐
 │ WebSocket    │──┼──── time is taken ───▶ │ channel │──▶│ Session::run() │──▶ file, synced each second
 ├──────────────┤  │     here               └─────────┘   │  writer, stats │──▶ status line on stderr
 │ HTTP client  │──┘                                      └────────────────┘
 └──────────────┘
```

- A source runs on its own thread (or task) and gives each unit to a `Sink`.
- `Sink::event()` takes the time at once, from the one shared clock, and puts
  the record on a channel. It never blocks on the disk.
- `Session::run()` is the one loop that writes. It takes records from the
  channel, writes them, counts them, prints the status, and syncs the file.
- On a stop, the caller can still add last records (for example an action
  that puts a receiver back as it was). Then `Session::finish()` drains the
  channel, writes the footer and syncs.

## Core: `adsb-recorder-core`

Library name `adsb_recorder_core`. Modules:

| Module | Contents |
|---|---|
| `clock` | `Clock`: made at the start; `now_ns()` from a monotonic clock; the start as Unix milliseconds and as RFC 3339 text. The date arithmetic is our own, with tests: no date crate |
| `record` | `Header`, `Event`, `Note`, `Footer`, the `Record` enum, `Direction`, `Level`, `Payload` (`Bytes` or `Text`); to and from one JSON line, exactly as FORMAT.md says |
| `writer` | `RecordingWriter<W: SyncWrite>`: header first, then records; counts events and payload bytes; `finish(t, reason)` writes the footer. `SyncWrite` is `Write` with a `sync()`, for a file or for memory |
| `reader` | `RecordingReader<R: BufRead>`: gives the header, then each record; ignores unknown fields and unknown types; refuses an unknown version; reports a cut last line without failing on the lines before it |
| `gdl90` | A streaming frame splitter (flag byte `0x7E`), the byte un-stuffing (`0x7D`), the CRC check, and the message ID of a frame. For the status only. Also `encode_frame`, which a simulated receiver needs. Compared on 2026-12-23 with section 2.2 of the FAA's public GDL 90 document (560-1058-00 Rev A): its CRC code, and its example heartbeat |
| `stats` | Counters for each source: events, bytes, the time of the last one, the rate over the last second. For sources marked as GDL 90: counters for each message ID, and bad frames. A handle that other threads can read |
| `status` | Makes the status line and the alarm lines from the stats |
| `session` | `SessionConfig`, `Session`, `Sink`, `StopFlag`, `RunEnd`, `Summary`, and `install_ctrl_c()` |

### Session

```rust
pub struct SessionConfig {
    pub out_path: PathBuf,
    pub tool: String,              // "adsb-wifi-recorder 0.1.0"
    pub profile: String,
    pub sources: Vec<String>,      // planned src labels, for the header
    pub meta: BTreeMap<String, String>,
    pub gdl90_sources: Vec<String>, // src labels whose payloads are GDL 90
    pub silence_alarm: Duration,   // default 5 s
    pub max_duration: Option<Duration>,
    pub status: StatusMode,        // Stderr or Quiet
}

impl SessionConfig {
    pub fn new(out_path, tool, profile) -> SessionConfig;   // the rest at its default
}

impl Session {
    pub fn create(cfg: SessionConfig) -> io::Result<(Session, Sink, StopFlag)>;
    pub fn stats(&self) -> StatsHandle;
    pub fn run(&mut self) -> io::Result<()>;      // until the stop flag, the time limit, or no sink is left
    pub fn ended_by(&self) -> Option<RunEnd>;     // why run() returned
    pub fn finish(self, reason: &str) -> io::Result<Summary>;
}

impl Sink {   // Clone + Send + Sync
    pub fn event(&self, src: &str, dir: Direction, peer: Option<String>, payload: Payload);
    pub fn note(&self, level: Level, src: Option<&str>, text: impl Into<String>);
    pub fn alert(&self, src: Option<&str>, text: impl Into<String>);  // a warn note, and a full line on the screen
    pub fn now_ns(&self) -> u64;
}
```

- `Session::create` refuses to write over a file that exists.
- When `run()` returns, also with an error, the stop flag is set, so that the
  sources end.
- `finish()` writes every record that was given before the call. For records
  given during the call, it waits 300 ms.
- A link crate writes nothing to stderr while `run()` runs, because that
  breaks the status line. It uses `Sink::alert`.
- A source thread reads with a timeout, so that it sees the stop flag.
- `install_ctrl_c` catches Ctrl-C, and on Unix also SIGTERM and SIGHUP (a
  closed terminal window). The first one sets the stop flag. A second one
  ends the process at once.
- The order in a link crate's `main`: `create`, `install_ctrl_c`, start the
  sources with clones of the sink and the stop flag, `run()`, add the last
  records, `finish()`.

### Status

On a terminal, one line that renews each second. When stderr is not a
terminal, one line each 10 seconds. Alarms are full lines that stay.

```
00:12:07  udp:4000 312/s  ws:/traffic 14/s  ws:/status 1/s | gdl90 hb 1 own 1 trf 290 upl 12 bad 0 | 41.2 MB
!! 00:12:15  no data on udp:4000 for 6 s
   00:12:24  data is back on udp:4000 after 15 s
```

- A source gets the silence alarm only after it has given data one time. A
  source that never gave data is shown as `waiting`.
- An `http:` source is not in the status line and gets no silence alarm: it
  speaks one time and then is silent by design.
- The GDL 90 numbers are rates in the last second, summed over all GDL 90
  sources. `bad` is a total. At most six message types are shown, and the
  heartbeat always is.
- The size is the sum of the payloads, not the size of the file.
- Only `in` events count for a rate and for a silence.

### Dependencies of the core

| Crate | Why plain code will not do |
|---|---|
| `serde`, `serde_json` | To write and, above all, to read JSON correctly |
| `ctrlc`, with `termination` | The standard library cannot catch Ctrl-C, SIGTERM or SIGHUP |

## Wi-Fi: `adsb-wifi-recorder`

Command `adsbrec-wifi <profile> [options]`.

### Sources

- **UDP** (`udp:<port>`): binds `0.0.0.0:<port>` before all else, because a
  Stratux sends only to an open port. One datagram is one event, as `hex`,
  with the sender as `peer`.
- **WebSocket** (`ws:<path>`): a client to `ws://<host>:<port><path>`. A text
  message is `text`, a binary message is `hex`. When the connection closes or
  fails: a note, and a new try after 2 s, then longer, to 10 s at most. Each
  connect and disconnect is a note.
- **HTTP** (`http:<METHOD> <path>`): plain HTTP/1.1 on a TCP socket, written
  by hand, with `Connection: close` and `Accept-Encoding: identity`. The
  request as sent is an `out` event. The complete answer, headers included,
  is an `in` event: `text` if it is valid UTF-8, else `hex`. A failure is a
  note, and the recording continues.

### Profiles

| Profile | Host | UDP | WebSockets | HTTP GET at the start | Sent to the receiver |
|---|---|---|---|---|---|
| `stratux` | `192.168.10.1` | 4000 | `/traffic`, `/status` | `/getStatus`, `/getSettings`, `/getSituation`, `/getTowers` | Nothing |
| `sentry` | `192.168.4.1` | 4000 | `/`, `/stats` | `/?action=get`, `/settings/?action=get` | The mode switch only |
| `generic` | none | 4000 | none | none | Nothing |

A profile is a small table in its own file. It names no behavior that the
sources do not have.

**The Sentry's mode switch**, the one thing that a recorder sends:

- A Sentry starts in a mode that only ForeFlight can read. Its stream then has
  only the message IDs `0x25` and `0x26`. In "Compatibility Mode" it sends
  standard GDL 90, and the heartbeat `0x00` is there.
- The recorder first records 8 seconds as they are. If it then sees data, and
  no heartbeat, it sends `POST /settings/?action=set` with the JSON body
  `{"publicGDL90": true}`, and writes a note.
- If the stream later loses its heartbeat again (the Sentry was switched off
  and on), the recorder sends the switch again.
- At the stop, if the recorder turned the mode on, it sends
  `{"publicGDL90": false}`, so that the Sentry is as it was.
- `--no-switch` sends nothing at all. `--keep-mode` does not set it back.
- These facts are from a third party's notes on one Sentry Plus firmware.
  They are not confirmed by us.

**The Stratux's sleep logic.** A Stratux stops sending UDP to a client that
does not answer its pings, or whose port 4000 is closed. When UDP is silent
and a WebSocket or an HTTP request of the same run worked, the recorder says
so in a note and on the screen: the receiver is there, but it sends no UDP,
and on a Mac the firewall's stealth mode can be the cause.

### Options

`--host <ip>`, `--http-port <n>` (default 80), `--udp-port <n>`,
`--out <file>`, `--seconds <n>`, `--no-switch`, `--keep-mode`, `--quiet`,
`--help`, `--version`.

### Dependencies of the Wi-Fi crate

| Crate | Why plain code will not do |
|---|---|
| `tungstenite`, with no TLS | The WebSocket handshake, framing, masking and pings are easy to get subtly wrong |
| `lexopt` | Small and correct argument reading. No large framework |

## Serial: `adsb-serial-recorder`

Command `adsbrec-serial <device> [--baud <n>] [--text] [--out <file>]
[--seconds <n>]`, and `adsbrec-serial --list`.

- Source `serial:<device>`. Each read that gives bytes is one event, as `hex`
  (or `text` with `--text`, for a port that sends lines such as NMEA).
- 8 data bits, no parity, 1 stop bit. The default speed is 38400.
- The source is marked as GDL 90 for the status, unless `--text` is given.
- When the port fails: a note, and a new try each 2 s.
- A classic Bluetooth serial device shows as a serial port on macOS, so this
  crate records it too.
- Not tried on a real receiver.

| Crate | Why plain code will not do |
|---|---|
| `serialport`, with no default features | To set the speed and to list ports needs each system's own calls |
| `lexopt` | As above |

## Bluetooth: `adsb-bluetooth-recorder`

Command `adsbrec-bluetooth --scan [--seconds <n>]` lists the devices in
range. `adsbrec-bluetooth <name or id> [--characteristic <uuid>]...
[--out <file>] [--seconds <n>]` records.

- Bluetooth LE only, as a central.
- It connects, finds the services, and subscribes to each characteristic that
  can notify or indicate, or only to those that are named.
- Source `ble:<service uuid>/<characteristic uuid>`. Each notification is one
  event, as `hex`.
- It writes to no characteristic, except what a subscription itself needs.
- When the connection fails: a note, and a new try.
- Not tried on a real receiver. The parts with no radio have tests.

| Crate | Why plain code will not do |
|---|---|
| `btleplug` | Bluetooth LE needs each system's own framework |
| `tokio`, with few features | `btleplug` is asynchronous and needs a runtime |
| `futures` or `tokio-stream` | To read `btleplug`'s notification stream |
| `lexopt` | As above |

## Tests and checks

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `cargo check --target aarch64-unknown-linux-musl -p adsb-recorder-core -p adsb-wifi-recorder`
  (the core and the Wi-Fi crate must build for a Raspberry Pi)

Tests use no real receiver and no fixed port. A test makes its own simulated
receiver on `127.0.0.1` with ports that the system chooses.

## To confirm on real receivers

- Stratux: the paths above, and what its `/status` stream holds.
- Stratux: that a Mac in firewall stealth mode gets no UDP.
- Sentry: all the facts of the mode switch, and if its HTTP answers come
  compressed in spite of `Accept-Encoding: identity`.
- macOS: which permission prompts appear (local network, Bluetooth).
