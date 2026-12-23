//! The words on the screen: the status line and the alarm lines.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

use crate::gdl90::HEARTBEAT_ID;
use crate::stats::Snapshot;

/// The most message IDs that the status line shows.
pub const MAX_IDS_SHOWN: usize = 6;

const NS_PER_SECOND: u64 = 1_000_000_000;

/// True for a source that is a request and its answer, not a stream. It gives
/// its data one time, so it has no rate and it cannot go silent.
fn is_exchange(src: &str) -> bool {
    src.starts_with("http:")
}

/// The status line for this snapshot, for example
/// `00:12:07  udp:4000 312/s  ws:/status waiting | gdl90 hb 1 bad 0 | 41.2 MB`.
///
/// A source is shown by its short name in `names`, which has the `src` labels
/// as its keys, and by its label when it has no name there.
///
/// It leaves out the `http:` sources. It shows the GDL 90 part when a source
/// that is marked as GDL 90 has given data, with the counts of all such sources
/// added. The size at the end is that of all payloads.
pub fn status_line(snapshot: &Snapshot, names: &BTreeMap<String, String>) -> String {
    let mut line = format_elapsed(snapshot.at_ns);
    for source in &snapshot.sources {
        if is_exchange(&source.src) {
            continue;
        }
        line += "  ";
        line += names.get(&source.src).unwrap_or(&source.src);
        if source.first_in_ns.is_none() {
            line += " waiting";
        } else {
            line += &format!(" {}/s", source.rate);
        }
    }
    if let Some(gdl90) = gdl90_part(snapshot) {
        line += " | ";
        line += &gdl90;
    }
    let bytes = snapshot.sources.iter().map(|s| s.bytes).sum();
    line += " | ";
    line += &format_size(bytes);
    line
}

fn gdl90_part(snapshot: &Snapshot) -> Option<String> {
    let mut seen = false;
    let mut bad = 0;
    // For each ID: the rate and the count over all sources.
    let mut ids: BTreeMap<u8, (u64, u64)> = BTreeMap::new();
    for source in &snapshot.sources {
        let Some(gdl90) = &source.gdl90 else {
            continue;
        };
        seen |= source.first_in_ns.is_some();
        bad += gdl90.bad;
        for (&id, stats) in &gdl90.ids {
            let sum = ids.entry(id).or_default();
            sum.0 += stats.rate;
            sum.1 += stats.count;
        }
    }
    if !seen {
        return None;
    }
    let mut shown: Vec<(u8, u64, u64)> = ids.into_iter().map(|(id, (r, c))| (id, r, c)).collect();
    // The heartbeat is always kept: its absence is what a person looks for.
    shown.sort_by_key(|&(id, rate, count)| (id != HEARTBEAT_ID, Reverse(rate), Reverse(count), id));
    shown.truncate(MAX_IDS_SHOWN);
    // A fixed order, so that the numbers do not jump about.
    shown.sort_by_key(|&(id, _, _)| (display_rank(id), id));

    let mut part = "gdl90".to_owned();
    for (id, rate, _) in shown {
        part += &format!(" {} {rate}", short_id(id));
    }
    part += &format!(" bad {bad}");
    Some(part)
}

fn display_rank(id: u8) -> u8 {
    match id {
        0x00 => 0,
        0x0a => 1,
        0x0b => 2,
        0x14 => 3,
        0x07 => 4,
        0x65 => 5,
        _ => 6,
    }
}

/// The short name of a GDL 90 message ID: `hb`, `upl`, `own`, `alt`, `trf`,
/// `ff`, or `x` and two hex digits for any other.
pub fn short_id(id: u8) -> String {
    match id {
        0x00 => "hb".to_owned(),
        0x07 => "upl".to_owned(),
        0x0a => "own".to_owned(),
        0x0b => "alt".to_owned(),
        0x14 => "trf".to_owned(),
        0x65 => "ff".to_owned(),
        other => format!("x{other:02x}"),
    }
}

/// Nanoseconds since the start as `HH:MM:SS`.
pub fn format_elapsed(ns: u64) -> String {
    let seconds = ns / NS_PER_SECOND;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// A size as `B`, `kB`, `MB` or `GB`, in steps of 1000.
pub fn format_size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    for unit in ["kB", "MB"] {
        // From here on the value would round to 1000.0.
        if value < 999.95 {
            return format!("{value:.1} {unit}");
        }
        value /= 1000.0;
    }
    format!("{value:.1} GB")
}

/// The full line for a warning that the program wants a person to see, for
/// example `!! 00:00:09  udp:4000: the receiver sends no UDP`.
pub fn alert_line(t_ns: u64, src: Option<&str>, text: &str) -> String {
    let src = src.map(|s| format!("{s}: ")).unwrap_or_default();
    format!("!! {}  {src}{text}", format_elapsed(t_ns))
}

/// Which side of a silence an [`Alarm`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlarmKind {
    /// A source has given nothing for too long.
    Silent,
    /// A silent source has given data again.
    Back,
}

/// The start or the end of a silence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alarm {
    /// Start or end.
    pub kind: AlarmKind,
    /// The source.
    pub src: String,
    /// When this was seen, in nanoseconds since the start.
    pub at_ns: u64,
    /// The whole seconds since the last data before the silence.
    pub seconds: u64,
}

impl Alarm {
    /// The full line for the screen.
    pub fn line(&self) -> String {
        let time = format_elapsed(self.at_ns);
        let (src, seconds) = (&self.src, self.seconds);
        match self.kind {
            AlarmKind::Silent => format!("!! {time}  no data on {src} for {seconds} s"),
            AlarmKind::Back => format!("   {time}  data is back on {src} after {seconds} s"),
        }
    }

    /// The text for the note in the file, where the source is its own field.
    pub fn note_text(&self) -> String {
        match self.kind {
            AlarmKind::Silent => format!("no data for {} s", self.seconds),
            AlarmKind::Back => format!("data is back after {} s", self.seconds),
        }
    }
}

#[derive(Debug)]
struct Watched {
    last_ns: u64,
    silent: bool,
}

/// Watches for sources that stop giving data. A source is watched from its
/// first data on. `http:` sources are not watched.
#[derive(Debug)]
pub struct SilenceWatch {
    limit_ns: u64,
    sources: BTreeMap<String, Watched>,
}

impl SilenceWatch {
    /// A watch that calls a source silent after `limit` with no data. With
    /// `Duration::MAX` it never does.
    pub fn new(limit: Duration) -> SilenceWatch {
        SilenceWatch {
            limit_ns: u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX),
            sources: BTreeMap::new(),
        }
    }

    /// Tells the watch that data came from a source at `t_ns`. Gives the alarm
    /// for the end of its silence, if it was silent.
    pub fn data(&mut self, src: &str, t_ns: u64) -> Option<Alarm> {
        if is_exchange(src) {
            return None;
        }
        let Some(watched) = self.sources.get_mut(src) else {
            let watched = Watched {
                last_ns: t_ns,
                silent: false,
            };
            self.sources.insert(src.to_owned(), watched);
            return None;
        };
        let gap = t_ns.saturating_sub(watched.last_ns);
        watched.last_ns = watched.last_ns.max(t_ns);
        std::mem::take(&mut watched.silent).then(|| Alarm {
            kind: AlarmKind::Back,
            src: src.to_owned(),
            at_ns: t_ns,
            seconds: gap / NS_PER_SECOND,
        })
    }

    /// Gives one alarm for each source that has become silent by `now_ns`.
    pub fn check(&mut self, now_ns: u64) -> Vec<Alarm> {
        let mut alarms = Vec::new();
        for (src, watched) in &mut self.sources {
            let gap = now_ns.saturating_sub(watched.last_ns);
            if !watched.silent && gap >= self.limit_ns {
                watched.silent = true;
                alarms.push(Alarm {
                    kind: AlarmKind::Silent,
                    src: src.clone(),
                    at_ns: now_ns,
                    seconds: gap / NS_PER_SECOND,
                });
            }
        }
        alarms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::{Gdl90Stats, IdStats, SourceStats};

    fn source(src: &str, rate: u64, bytes: u64) -> SourceStats {
        SourceStats {
            src: src.to_owned(),
            events: 1,
            bytes,
            first_in_ns: Some(0),
            last_in_ns: Some(0),
            rate,
            gdl90: None,
        }
    }

    fn ids(list: &[(u8, u64, u64)]) -> Gdl90Stats {
        let ids = list
            .iter()
            .map(|&(id, rate, count)| {
                let stats = IdStats {
                    count,
                    last_ns: 0,
                    rate,
                };
                (id, stats)
            })
            .collect();
        Gdl90Stats { ids, bad: 0 }
    }

    fn at(seconds: u64, sources: Vec<SourceStats>) -> Snapshot {
        Snapshot {
            at_ns: seconds * NS_PER_SECOND + 20_000_000,
            sources,
        }
    }

    #[test]
    fn the_line_of_the_design_document() {
        let mut udp = source("udp:4000", 312, 41_000_000);
        udp.gdl90 = Some(ids(&[
            (0x14, 290, 9000),
            (0x07, 12, 500),
            (0x00, 1, 727),
            (0x0a, 1, 727),
        ]));
        let snapshot = at(
            727,
            vec![
                udp,
                source("ws:/traffic", 14, 150_000),
                source("ws:/status", 1, 50_000),
                source("http:GET /getStatus", 0, 0),
            ],
        );
        assert_eq!(
            status_line(&snapshot, &BTreeMap::new()),
            "00:12:07  udp:4000 312/s  ws:/traffic 14/s  ws:/status 1/s | \
             gdl90 hb 1 own 1 trf 290 upl 12 bad 0 | 41.2 MB"
        );
    }

    #[test]
    fn waiting_sources_and_no_gdl90_part_before_data() {
        let waiting = SourceStats {
            src: "udp:4000".to_owned(),
            gdl90: Some(Gdl90Stats::default()),
            ..SourceStats::default()
        };
        let snapshot = at(3, vec![waiting, source("ws:/status", 0, 12)]);
        let none = BTreeMap::new();
        assert_eq!(
            status_line(&snapshot, &none),
            "00:00:03  udp:4000 waiting  ws:/status 0/s | 12 B"
        );
        assert_eq!(status_line(&at(0, vec![]), &none), "00:00:00 | 0 B");
    }

    #[test]
    fn a_source_with_a_short_name_is_shown_by_it() {
        const LONG: &str =
            "ble:0000180d-0000-1000-8000-00805f9b34fb/00002a37-0000-1000-8000-00805f9b34fb";
        const OTHER: &str =
            "ble:6e400001-b5a3-f393-e0a9-e50e24dcca9e/6e400003-b5a3-f393-e0a9-e50e24dcca9e";
        let mut silent = SourceStats {
            src: OTHER.to_owned(),
            ..SourceStats::default()
        };
        let request = source("http:GET /x", 0, 0);
        let snapshot = at(
            5,
            vec![source(LONG, 2, 1200), silent.clone(), request.clone()],
        );
        assert_eq!(
            status_line(&snapshot, &BTreeMap::new()),
            format!("00:00:05  {LONG} 2/s  {OTHER} waiting | 1.2 kB")
        );
        // A name for a label that is not there does nothing, and a name does
        // not bring an `http:` source into the line.
        let names = BTreeMap::from(
            [
                (LONG, "ble:2a37"),
                ("ble:not/here", "ble:ffff"),
                ("http:GET /x", "x"),
            ]
            .map(|(label, name)| (label.to_owned(), name.to_owned())),
        );
        assert_eq!(
            status_line(&snapshot, &names),
            format!("00:00:05  ble:2a37 2/s  {OTHER} waiting | 1.2 kB")
        );
        silent.first_in_ns = Some(0);
        let snapshot = at(5, vec![source(LONG, 2, 1200), silent, request]);
        assert_eq!(
            status_line(&snapshot, &names),
            format!("00:00:05  ble:2a37 2/s  {OTHER} 0/s | 1.2 kB")
        );
    }

    #[test]
    fn only_the_busiest_ids_and_always_the_heartbeat() {
        let mut first = source("udp:1", 0, 0);
        first.gdl90 = Some(ids(&[
            (0x00, 0, 3),
            (0x25, 50, 50),
            (0x26, 40, 40),
            (0x0b, 1, 1),
            (0x65, 30, 30),
        ]));
        let mut second = source("serial:x", 0, 0);
        let mut counts = ids(&[(0x65, 30, 30), (0x10, 0, 9), (0x11, 0, 8), (0x14, 7, 7)]);
        counts.bad = 4;
        second.gdl90 = Some(counts);
        assert_eq!(
            status_line(&at(1, vec![first, second]), &BTreeMap::new()),
            "00:00:01  udp:1 0/s  serial:x 0/s | \
             gdl90 hb 0 alt 1 trf 7 ff 60 x25 50 x26 40 bad 4 | 0 B"
        );
    }

    #[test]
    fn sizes_and_times() {
        let sizes = [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1.0 kB"),
            (999_949, "999.9 kB"),
            (999_999, "1.0 MB"),
            (41_200_000, "41.2 MB"),
            (1_500_000_000, "1.5 GB"),
            (2_500_000_000_000, "2500.0 GB"),
        ];
        for (bytes, text) in sizes {
            assert_eq!(format_size(bytes), text, "{bytes}");
        }
        assert_eq!(format_elapsed(0), "00:00:00");
        assert_eq!(format_elapsed(3_661 * NS_PER_SECOND), "01:01:01");
        assert_eq!(format_elapsed(360_000 * NS_PER_SECOND), "100:00:00");
        assert_eq!(short_id(0x26), "x26");
        assert_eq!(short_id(0x07), "upl");
        assert_eq!(
            alert_line(9 * NS_PER_SECOND, Some("udp:1"), "no UDP"),
            "!! 00:00:09  udp:1: no UDP"
        );
        assert_eq!(alert_line(0, None, "no UDP"), "!! 00:00:00  no UDP");
    }

    #[test]
    fn one_alarm_for_a_silence_and_one_line_for_its_end() {
        let ms = 1_000_000;
        let mut watch = SilenceWatch::new(Duration::from_secs(5));
        // Nothing is watched before it gives data.
        assert!(watch.check(100 * NS_PER_SECOND).is_empty());
        assert_eq!(watch.data("udp:4000", 729_000 * ms), None);
        assert_eq!(watch.data("http:GET /x", 729_000 * ms), None);
        assert!(watch.check(733_999 * ms).is_empty());

        let alarms = watch.check(735_200 * ms);
        assert_eq!(alarms.len(), 1);
        assert_eq!(alarms[0].line(), "!! 00:12:15  no data on udp:4000 for 6 s");
        assert_eq!(alarms[0].note_text(), "no data for 6 s");
        assert!(watch.check(740_000 * ms).is_empty());

        let back = watch.data("udp:4000", 744_300 * ms).unwrap();
        assert_eq!(
            back.line(),
            "   00:12:24  data is back on udp:4000 after 15 s"
        );
        assert_eq!(back.note_text(), "data is back after 15 s");
        assert_eq!(watch.data("udp:4000", 744_400 * ms), None);
        // It can go silent again.
        assert_eq!(watch.check(750_000 * ms).len(), 1);
    }

    #[test]
    fn with_the_longest_limit_no_source_is_ever_silent() {
        const YEAR: u64 = 365 * 24 * 3600 * NS_PER_SECOND;
        let mut watch = SilenceWatch::new(Duration::MAX);
        assert_eq!(watch.data("ble:a/b", 0), None);
        for now_ns in [6 * NS_PER_SECOND, YEAR, 100 * YEAR] {
            assert!(watch.check(now_ns).is_empty(), "{now_ns}");
        }
        // No silence, so no end of one either.
        assert_eq!(watch.data("ble:a/b", 100 * YEAR), None);
    }
}
