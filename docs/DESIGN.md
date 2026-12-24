# Design

## Purpose

To record what an ADS-B receiver sends to an EFB app, byte for byte, with the
time of each piece, into one file that can be read again. See
[FORMAT.md](../crates/adsb-recorder-core/FORMAT.md), in the core crate, for the
file.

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
   what arrives, and an alarm says at once when a source goes silent. One
   exception: the Bluetooth crate has no silence alarm (see its section).
5. **Lose one second at most.** The file is written and synced to the disk
   each second. A crash or a pulled power cable loses no more than that.
6. **Few dependencies, all pure Rust to build.** Each dependency is named in
   this document with its reason. No dependency may need a C compiler or a C
   library to be installed. Our own code has no `unsafe`. One exception, for
   one crate on one system: the Bluetooth crate on Linux (see its section).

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
    pub silence_alarm: Duration,   // default 5 s; Duration::MAX for no alarm
    pub max_duration: Option<Duration>,
    pub status: StatusMode,        // Stderr or Quiet
    pub status_names: BTreeMap<String, String>, // short names for the status line, by src label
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
- A link crate whose library owns the session calls `install_ctrl_c` in its
  `main`, on a flag of its own, before `create`. The library passes that flag
  on to the session's flag.
- `status_names` gives a source a short name in the status line. The file,
  the alarms, the alerts and the summary always have the full label, so that
  a line on the screen can be found in the file.

### Status

On a terminal, one line that renews each second. When stderr is not a
terminal, one line each 10 seconds. Alarms are full lines that stay.

```
00:12:07  udp:4000 312/s  ws:/traffic 14/s  ws:/status 1/s | gdl90 hb 1 own 1 trf 290 upl 12 bad 0 | 41.2 MB
!! 00:12:15  no data on udp:4000 for 6 s
   00:12:24  data is back on udp:4000 after 15 s
```

- A source is shown by its short name, if `status_names` has one, else by its
  label.
- A source gets the silence alarm only after it has given data one time. A
  source that never gave data is shown as `waiting`. With a `silence_alarm`
  of `Duration::MAX` there is no silence alarm at all.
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

- **UDP** (`udp:<port>`): binds the port on `0.0.0.0`, or on the `--bind`
  address, before all else, because a
  Stratux sends only to an open port. One datagram is one event, as `hex`,
  with the sender as `peer`. If another program has the port, the recorder
  says so and makes no file.
- **WebSocket** (`ws:<path>`): a client to `ws://<host>:<port><path>`. A text
  message is `text`, a binary message is `hex`. When the connection closes or
  fails: a note, and a new try after 2 s, then longer, to 10 s at most. Each
  connect and disconnect is a note.

  A connection can also die with no close, when a receiver restarts or the
  Wi-Fi drops. A ping cannot find this out (a Stratux's `/status` never
  answers one), so the test is silence. A profile says for each path if it is
  *steady*: the receiver sends on it at least each few seconds, whatever
  happens in the air.
  - A steady stream with no frame of any kind (a ping counts) for 15 s,
    counted from the connect or the last frame, is taken for dead: an alert,
    the connection is dropped with no close frame, and it is made again.
  - A stream that is not steady cannot judge by itself, so it follows. A
    count that all the streams share goes up each time a steady stream loses
    its connection (closed, failed or found dead), and again when it is
    connected again. When the count has gone up and the following stream has
    had no frame for 15 s, its connection is made again, with an `info` note.
    Only a frame that comes after it saw the count go up shows that its
    connection lives: one from before can have come just before the link
    died. The count goes up at the return too, because the link can die
    between the loss and the return.
  - For a steady stream, the wait goes back to 2 s only once a frame has
    come, so that a receiver that accepts and then says nothing is not asked
    each 2 s.
  - Not found: a following stream whose own connection dies while the steady
    one lives. And a quiet following stream can be connected again one or two
    times with no need, after a loss of the steady one.
  - A text message that is not valid UTF-8 is not recorded: the WebSocket
    library refuses it, and the connection is made again.
- **HTTP** (`http:<METHOD> <path>`): plain HTTP/1.1 on a TCP socket, written
  by hand, with `Connection: close` and `Accept-Encoding: identity`. The
  request as sent is an `out` event. The complete answer, headers included,
  is an `in` event: `text` if it is valid UTF-8, else `hex`. A failure is a
  note, and the recording continues. An answer ends when the receiver closes
  the connection or when its `Content-Length` is complete. Limits: 5 s to
  connect, 5 s with nothing new, 30 s in all, 8 MB. What has come is recorded
  also when a limit cuts it, with a note. The GET requests of a profile run
  one after the other at the start.

### Profiles

| Profile | Host | UDP | WebSockets | HTTP GET at the start | Sent to the receiver |
|---|---|---|---|---|---|
| `stratux` | `192.168.10.1` | 4000 | `/traffic`, `/status` (steady) | `/getStatus`, `/getSituation`, `/getTowers` | Nothing |
| `sentry` | `192.168.4.1` | 4000 | `/` (steady), `/stats` (steady) | `/?action=get`, `/settings/?action=get` | The mode switch only |
| `generic` | none | 4000 | none | none | Nothing |

A profile is a small table in its own file. It names no behavior that the
sources do not have.

**No settings of a Stratux.** The `stratux` profile does not ask for
`/getSettings`, although that request only reads. By Stratux's public source,
the answer is all the settings, and they hold Wi-Fi passwords: the Stratux's
own, and on some versions those of other networks that it joins. A recording
is copied and shared, and the recorder decodes nothing, so it cannot leave a
field out. A test fails if a profile asks for a settings page. The Sentry's
`/settings/?action=get` is the one exception for now, because it is not
confirmed what a Sentry answers there.

**The Sentry's mode switch**, the one thing that a recorder sends:

- A Sentry starts in a mode that only ForeFlight can read. Its stream then has
  only the message IDs `0x25` and `0x26`. In "Compatibility Mode" it sends
  standard GDL 90, and the heartbeat `0x00` is there.
- The recorder records the stream as it is. When UDP data has come for 8
  seconds with no heartbeat in it, it sends `POST /settings/?action=set` with
  the JSON body `{"publicGDL90": true}`, and says so in a note and on the
  screen. The 8 seconds count from the latest of: the first datagram, the
  first one after a silence of 8 seconds or more, the last heartbeat, the last
  sending. So a Sentry that is already in Compatibility Mode is not touched,
  and a Sentry that was switched off and on gets the switch again.
- With no UDP data at all, nothing is sent: there is nothing to judge by.
- At the stop, if the recorder sent the switch, it sends
  `{"publicGDL90": false}`, so that the Sentry is as it was. It does so also
  when the answer to the switch was bad or missing, because the request can
  have taken effect. The exchange is in the file.
- `--no-switch` never sends the switch; the GET requests and the WebSockets
  stay. `--keep-mode` does not set it back.
- A recorder that is killed, or that gets a second Ctrl-C, cannot set the mode
  back. By the same notes, a Sentry leaves the mode by itself at its next
  power-up.
- These facts are from a third party's notes on one Sentry Plus firmware.
  They are not confirmed by us.

**The Stratux's sleep logic.** A Stratux stops sending UDP to a client that
does not answer its pings, or whose port 4000 is closed. When UDP has been
silent for 10 s and a WebSocket or an HTTP request of the same run worked, the
recorder says so in a note and on the screen, one time in a run: the receiver
answers, but no UDP data arrives. On a Mac the firewall can block incoming
connections for the program, or its stealth mode can keep the Mac from
answering the pings.

### Options

`--host <ip>`, `--http-port <n>` (default 80), `--udp-port <n>`,
`--bind <ip>` (default `0.0.0.0`), `--out <file>`, `--seconds <n>`,
`--no-switch`, `--keep-mode`, `--quiet`, `--help` (`-h`), `--version` (`-V`).

- `--host` and `--http-port` are refused with `generic`, which connects to
  nothing.
- Exit status: 0 for a recording that ended cleanly, 2 for wrong arguments, 1
  for every other error. The serial and Bluetooth commands do the same.
- Outside the status line, the command writes two lines to stderr, unless
  `--quiet`: where it records to, and, before it sets a Sentry back, that
  Ctrl-C must not be pressed now.

### Dependencies of the Wi-Fi crate

| Crate | Why plain code will not do |
|---|---|
| `tungstenite`, with no TLS | The WebSocket handshake, framing, masking and pings are easy to get subtly wrong |
| `lexopt` | Small and correct argument reading. No large framework |

## Serial: `adsb-serial-recorder`

Command `adsbrec-serial <device> [--baud <n>] [--text] [--out <file>]
[--seconds <n>] [--quiet]`, and `adsbrec-serial --list`. Also `--help` and
`--version`.

- Source `serial:<device>`, the path as given. Each read that gives bytes is
  one event, as `hex` (or `text` with `--text`, when the read is valid UTF-8,
  for a port that sends lines such as NMEA). A read is at most 4096 bytes.
- The port is opened before the file is made. If that fails, there is no file.
- 8 data bits, no parity, 1 stop bit, no flow control. The default speed is
  38400. On macOS, `--baud 0` leaves the speed as it is: a virtual port there
  takes none. The tests need this, because their simulated port is a
  pseudo-terminal.
- The header's `meta` holds `framing` (`8N1`) and `baud` (not with `--baud 0`).
- The source is marked as GDL 90 for the status, unless `--text` is given.
- When the port fails, or a read gives nothing: an alert, and a new try to
  open it each 2 s, with an `info` note when it is open again.
- Nothing is sent to the device.
- `--list` opens no port. On Linux it reads `/sys/class/tty` (the `libudev`
  feature of `serialport` is off, because it needs a C library). Some
  built-in ports can be missing from that list. A path given directly still
  opens.
- A classic Bluetooth serial device shows as a serial port on macOS, so this
  crate records it too. `--list` on macOS does not say that it is Bluetooth.
- Not tried on a real receiver.

| Crate | Why plain code will not do |
|---|---|
| `serialport`, with no default features | To set the speed and to list ports needs each system's own calls. Its license is MPL-2.0: we use it as it is and change nothing in it. On Linux with glibc it brings `unescaper`, which is `MIT OR GPL-3.0-only`: we take MIT |
| `lexopt` | As above |

## Bluetooth: `adsb-bluetooth-recorder`

Command `adsbrec-bluetooth --scan [--seconds <n>]` lists the devices in
range. `adsbrec-bluetooth <name or id> [--characteristic <uuid>]...
[--out <file>] [--seconds <n>] [--scan-seconds <n>] [--quiet]` records. Also
`--help` and `--version`.

- Bluetooth LE only, as a central.
- The device is the one with that id, else with that name, else with that name
  ignoring case. Two matches are an error that lists them. On macOS the id is
  a UUID that macOS makes up for this Mac, not the hardware address.
- The device is found and connected before the file is made. If that fails,
  there is no file, and no new try.
- It subscribes to each characteristic that can notify or indicate, or only to
  those that are named.
- Source `ble:<service uuid>/<characteristic uuid>`. Each notification is one
  event, as `hex`, with the device id as `peer`. Each service and
  characteristic of the device is written as an `info` note. The header's
  `meta` holds `device` and `name`.
- A label is too long for the status line, so each source has a short name
  there. A UUID of the Bluetooth standard
  (`0000xxxx-0000-1000-8000-00805f9b34fb`) is shown as its four hex digits
  (`ble:2a37`), any other as its first eight (`ble:6e400003`). Sources that
  would get the same name get the service in front (`ble:180d/2a37`). If they
  are then still the same, they keep the full label.
- There is no silence alarm. Nothing says how often a characteristic sends,
  so one that rightly sends seldom would raise it again and again. A lost
  connection gives an alert. A device that stays connected and stops sending
  gives no alarm: only the rate in the status line, `0/s`, shows it.
- It writes to no characteristic and reads none, except what a subscription
  itself needs. It has no pairing code.
- When the connection is lost: an alert, then each 3 s a new scan and a try to
  connect and subscribe, with an `info` note when it is back.
- `Session::run()` is not asynchronous. It runs on the main thread, and the
  Bluetooth work runs on a second thread that owns a small tokio runtime.
- **Not tried on a real receiver, and not run against a radio at all.** Only
  the parts with no radio have tests. The code that talks to the radio is in
  one file, `radio.rs`, written from the library's source and examples.

Known limits, from reading the library:

- If more than 256 notifications wait in the library's queue, it drops some
  and tells nobody. So a file from a very fast device may not be complete.
- A device that is connected to another app may not advertise, and then the
  scan does not find it.
- On macOS the first use shows a permission prompt for the terminal app.

**The exception to rule 6.** On macOS `btleplug` needs nothing but the
system's own framework. On Linux it talks to BlueZ through the D-Bus C
library: to build this crate there, that library's development package and
`pkg-config` must be installed. That holds for this crate only: the other
crates build with no C on every system.

| Crate | Why plain code will not do |
|---|---|
| `btleplug` | Bluetooth LE needs each system's own framework. Its license file says BSD-3-Clause: a program that is given to others must carry that notice |
| `tokio`, with `rt` and `time` only | `btleplug` is asynchronous and needs a runtime |
| `tokio-stream`, with no default features | To read `btleplug`'s notification stream |
| `uuid`, with no default features | To name characteristics. `btleplug` does not re-export it |
| `lexopt` | As above |

## Tests and checks

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `cargo check --target aarch64-unknown-linux-musl -p adsb-recorder-core -p adsb-wifi-recorder -p adsb-serial-recorder`
  (these three must build for a Raspberry Pi with no C. The Bluetooth crate
  is not in this check: see its section)

Tests use no real receiver and no fixed port. A test makes its own simulated
receiver: on `127.0.0.1` with ports that the system chooses, or a
pseudo-terminal for a serial port. No test touches Bluetooth. The Wi-Fi and
serial crates also run their built commands, with a real Ctrl-C.

## To confirm on real receivers

Nothing in this repository has run against a real receiver yet.

- Stratux: that the paths answer, and what its `/status` stream holds.
- Stratux: that a Mac in firewall stealth mode gets no UDP, and that the hint
  then appears.
- Stratux: what a recording shows when the stream stalls, which is the reason
  for this tool.
- Sentry: that its usual mode has no heartbeat, and that `0x25` and `0x26`
  come more often than each 8 s. If not, the switch is never sent.
- Sentry: that the POST path and body work, that `false` sets it back, and
  that the mode ends at a power-up.
- Sentry: the WebSocket paths `/` and `/stats`, that it copes with two GET
  requests and two WebSockets at one time, and if its HTTP answers come
  compressed in spite of `Accept-Encoding: identity`.
- Sentry: what `/settings/?action=get` answers. If it holds a password, the
  profile must not ask for it.
- Serial: a real USB adapter at 38400, what a pulled cable does, and that
  nothing leaves the TX line when the port opens (the system raises DTR and
  RTS, which resets some boards).
- Bluetooth: all of it.
- macOS: which permission prompts appear (firewall, local network,
  Bluetooth).
- Linux: nothing has run there. The three crates above are only checked to
  compile for it.
