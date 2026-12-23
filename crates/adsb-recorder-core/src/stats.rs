//! Counters for the live status, and for a link crate that needs to know what
//! has arrived.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::clock::Clock;
use crate::gdl90::Splitter;
use crate::record::{Direction, Event};

const NS_PER_SECOND: u64 = 1_000_000_000;

/// What one source has given. All times are nanoseconds since the start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceStats {
    /// The `src` label.
    pub src: String,
    /// All events with this label, `in` and `out`.
    pub events: u64,
    /// The sum of their payload sizes in bytes.
    pub bytes: u64,
    /// The time of the first `in` event. `None` if the receiver has given
    /// nothing on this source.
    pub first_in_ns: Option<u64>,
    /// The time of the last `in` event.
    pub last_in_ns: Option<u64>,
    /// The number of `in` events in the last whole second.
    pub rate: u64,
    /// The GDL 90 counts, for a source that is marked as GDL 90.
    pub gdl90: Option<Gdl90Stats>,
}

/// The GDL 90 counts of one source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gdl90Stats {
    /// The counts for each message ID, from good frames only.
    pub ids: BTreeMap<u8, IdStats>,
    /// The number of bad frames since the start.
    pub bad: u64,
}

/// The counts of one message ID of one source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdStats {
    /// Frames since the start.
    pub count: u64,
    /// The time of the event that held the last one.
    pub last_ns: u64,
    /// Frames in the last whole second.
    pub rate: u64,
}

/// All the counters at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The time of the snapshot, in nanoseconds since the start.
    pub at_ns: u64,
    /// The planned sources in their planned order, then the others in the
    /// order in which they first gave an event.
    pub sources: Vec<SourceStats>,
}

impl Snapshot {
    /// The counters of the source with this label.
    pub fn source(&self, src: &str) -> Option<&SourceStats> {
        self.sources.iter().find(|source| source.src == src)
    }
}

/// Counts events per second, to know the count of the last whole second. It
/// keeps the second before the newest one too, because that is the whole second
/// when the newest is still running.
#[derive(Clone, Copy, Debug, Default)]
struct Rate {
    second: u64,
    count: u64,
    earlier_second: u64,
    earlier_count: u64,
}

impl Rate {
    fn add(&mut self, t_ns: u64) {
        let second = t_ns / NS_PER_SECOND;
        if second == self.second {
            self.count += 1;
        } else if second > self.second {
            self.earlier_second = self.second;
            self.earlier_count = self.count;
            self.second = second;
            self.count = 1;
        } else if second == self.earlier_second {
            self.earlier_count += 1;
        }
    }

    fn last_second(&self, now_ns: u64) -> u64 {
        match (now_ns / NS_PER_SECOND).checked_sub(1) {
            Some(second) if second == self.second => self.count,
            Some(second) if second == self.earlier_second => self.earlier_count,
            _ => 0,
        }
    }
}

#[derive(Debug, Default)]
struct IdCounter {
    count: u64,
    last_ns: u64,
    rate: Rate,
}

#[derive(Debug, Default)]
struct Gdl90Counter {
    splitter: Splitter,
    ids: BTreeMap<u8, IdCounter>,
    bad: u64,
}

impl Gdl90Counter {
    fn add(&mut self, event: &Event) {
        let mut frames = self.splitter.push(event.payload.as_bytes());
        // A frame does not go from one datagram into the next.
        if event.src.starts_with("udp:") {
            frames.extend(self.splitter.reset());
        }
        for frame in frames {
            match frame.message_id {
                Some(id) if frame.crc_ok => {
                    let counter = self.ids.entry(id).or_default();
                    counter.count += 1;
                    counter.last_ns = counter.last_ns.max(event.t);
                    counter.rate.add(event.t);
                }
                _ => self.bad += 1,
            }
        }
    }

    fn snapshot(&self, now_ns: u64) -> Gdl90Stats {
        Gdl90Stats {
            ids: self
                .ids
                .iter()
                .map(|(&id, counter)| {
                    let stats = IdStats {
                        count: counter.count,
                        last_ns: counter.last_ns,
                        rate: counter.rate.last_second(now_ns),
                    };
                    (id, stats)
                })
                .collect(),
            bad: self.bad,
        }
    }
}

#[derive(Debug)]
struct SourceCounter {
    src: String,
    events: u64,
    bytes: u64,
    first_in_ns: Option<u64>,
    last_in_ns: Option<u64>,
    rate: Rate,
    gdl90: Option<Gdl90Counter>,
}

/// The counters of a recording.
#[derive(Debug)]
pub struct Stats {
    sources: Vec<SourceCounter>,
    gdl90_sources: BTreeSet<String>,
}

impl Stats {
    /// Empty counters. `planned` are the labels to show before they give
    /// anything. `gdl90_sources` are the labels whose payloads are GDL 90.
    pub fn new(planned: &[String], gdl90_sources: &[String]) -> Stats {
        let mut stats = Stats {
            sources: Vec::new(),
            gdl90_sources: gdl90_sources.iter().cloned().collect(),
        };
        for src in planned {
            stats.counter(src);
        }
        stats
    }

    /// Counts one event.
    pub fn record(&mut self, event: &Event) {
        let index = self.counter(&event.src);
        let source = &mut self.sources[index];
        source.events += 1;
        source.bytes += event.payload.len() as u64;
        if event.dir == Direction::Out {
            return;
        }
        source.first_in_ns = Some(source.first_in_ns.map_or(event.t, |t| t.min(event.t)));
        source.last_in_ns = source.last_in_ns.max(Some(event.t));
        source.rate.add(event.t);
        if let Some(gdl90) = &mut source.gdl90 {
            gdl90.add(event);
        }
    }

    /// The counters as they are at `now_ns`.
    pub fn snapshot(&self, now_ns: u64) -> Snapshot {
        Snapshot {
            at_ns: now_ns,
            sources: self
                .sources
                .iter()
                .map(|source| SourceStats {
                    src: source.src.clone(),
                    events: source.events,
                    bytes: source.bytes,
                    first_in_ns: source.first_in_ns,
                    last_in_ns: source.last_in_ns,
                    rate: source.rate.last_second(now_ns),
                    gdl90: source.gdl90.as_ref().map(|g| g.snapshot(now_ns)),
                })
                .collect(),
        }
    }

    /// The place of the counter of a source, made if it is new.
    fn counter(&mut self, src: &str) -> usize {
        if let Some(index) = self.sources.iter().position(|s| s.src == src) {
            return index;
        }
        self.sources.push(SourceCounter {
            src: src.to_owned(),
            events: 0,
            bytes: 0,
            first_in_ns: None,
            last_in_ns: None,
            rate: Rate::default(),
            gdl90: self.gdl90_sources.contains(src).then(Gdl90Counter::default),
        });
        self.sources.len() - 1
    }
}

/// Reads the counters of a running session from any thread.
///
/// The counters move when the session writes an event, in
/// [`Session::run`](crate::session::Session::run) and in
/// [`Session::finish`](crate::session::Session::finish), a moment after
/// [`Sink::event`](crate::session::Sink::event).
#[derive(Clone, Debug)]
pub struct StatsHandle {
    stats: Arc<Mutex<Stats>>,
    clock: Clock,
}

impl StatsHandle {
    pub(crate) fn new(stats: Stats, clock: Clock) -> StatsHandle {
        StatsHandle {
            stats: Arc::new(Mutex::new(stats)),
            clock,
        }
    }

    pub(crate) fn record(&self, event: &Event) {
        self.lock().record(event);
    }

    /// All the counters now.
    pub fn snapshot(&self) -> Snapshot {
        let stats = self.lock();
        // The time is read under the lock, so that no counted event is newer.
        stats.snapshot(self.clock.now_ns())
    }

    /// The GDL 90 message IDs that this source has given since the start, each
    /// with its number of good frames. Empty for a source that is unknown or
    /// not marked as GDL 90.
    pub fn gdl90_ids(&self, src: &str) -> BTreeMap<u8, u64> {
        self.gdl90(src)
            .map(|gdl90| gdl90.ids.iter().map(|(&id, s)| (id, s.count)).collect())
            .unwrap_or_default()
    }

    /// The GDL 90 message IDs that this source has given in the last `window`.
    pub fn gdl90_ids_within(&self, src: &str, window: Duration) -> BTreeSet<u8> {
        let window = u64::try_from(window.as_nanos()).unwrap_or(u64::MAX);
        let from = self.clock.now_ns().saturating_sub(window);
        self.gdl90(src)
            .map(|gdl90| {
                gdl90
                    .ids
                    .iter()
                    .filter(|(_, s)| s.last_ns >= from)
                    .map(|(&id, _)| id)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn gdl90(&self, src: &str) -> Option<Gdl90Stats> {
        let now = self.clock.now_ns();
        let stats = self.lock();
        let source = stats.sources.iter().find(|s| s.src == src)?;
        source.gdl90.as_ref().map(|g| g.snapshot(now))
    }

    fn lock(&self) -> MutexGuard<'_, Stats> {
        // Counters stay usable after a panic in another thread.
        self.stats.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gdl90::encode_frame;
    use crate::record::Payload;

    fn event(src: &str, t_ms: u64, dir: Direction, bytes: Vec<u8>) -> Event {
        Event {
            t: t_ms * 1_000_000,
            src: src.to_owned(),
            dir,
            peer: None,
            payload: Payload::Bytes(bytes),
        }
    }

    fn input(src: &str, t_ms: u64, bytes: Vec<u8>) -> Event {
        event(src, t_ms, Direction::In, bytes)
    }

    fn labels(labels: &[&str]) -> Vec<String> {
        labels.iter().map(|&s| s.to_owned()).collect()
    }

    #[test]
    fn counts_times_and_order() {
        let mut stats = Stats::new(&labels(&["ws:/a", "udp:1", "ws:/a"]), &[]);
        stats.record(&input("zz:1", 5, vec![0; 2]));
        stats.record(&input("udp:1", 10, vec![0; 3]));
        stats.record(&input("udp:1", 30, vec![0; 4]));
        stats.record(&event("udp:1", 40, Direction::Out, vec![0; 5]));
        let snapshot = stats.snapshot(2_000_000_000);
        let order: Vec<_> = snapshot.sources.iter().map(|s| s.src.as_str()).collect();
        assert_eq!(order, ["ws:/a", "udp:1", "zz:1"]);
        let udp = snapshot.source("udp:1").unwrap();
        assert_eq!((udp.events, udp.bytes), (3, 12));
        assert_eq!(udp.first_in_ns, Some(10_000_000));
        assert_eq!(udp.last_in_ns, Some(30_000_000));
        assert_eq!(snapshot.source("ws:/a").unwrap().first_in_ns, None);
        assert_eq!(udp.gdl90, None);
    }

    #[test]
    fn rate_of_the_last_whole_second() {
        let mut stats = Stats::new(&[], &[]);
        let rate = |stats: &Stats, t_ms: u64| {
            stats
                .snapshot(t_ms * 1_000_000)
                .source("udp:1")
                .unwrap()
                .rate
        };
        for t_ms in [0, 500, 999] {
            stats.record(&input("udp:1", t_ms, vec![]));
        }
        assert_eq!(rate(&stats, 999), 0);
        assert_eq!(rate(&stats, 1000), 3);
        // The running second does not hide the whole one.
        stats.record(&input("udp:1", 1001, vec![]));
        assert_eq!(rate(&stats, 1002), 3);
        // A late event from another thread still counts in its own second.
        stats.record(&input("udp:1", 998, vec![]));
        assert_eq!(rate(&stats, 1003), 4);
        assert_eq!(rate(&stats, 2000), 1);
        assert_eq!(rate(&stats, 3000), 0);
    }

    #[test]
    fn gdl90_ids_and_bad_frames() {
        let mut stats = Stats::new(&[], &labels(&["udp:1", "serial:x"]));
        let mut two = encode_frame(&[0x00, 1]);
        two.extend(encode_frame(&[0x14, 2]));
        stats.record(&input("udp:1", 100, two.clone()));
        let mut broken = encode_frame(&[0x14, 2]);
        broken[2] ^= 1;
        stats.record(&input("udp:1", 200, broken));
        stats.record(&event("udp:1", 300, Direction::Out, two));
        let gdl90 = stats.snapshot(1_000_000_000).sources[0]
            .gdl90
            .clone()
            .unwrap();
        assert_eq!(gdl90.bad, 1);
        assert_eq!(
            gdl90.ids[&0x14],
            IdStats {
                count: 1,
                last_ns: 100_000_000,
                rate: 1
            }
        );
        assert_eq!(gdl90.ids.len(), 2);
    }

    #[test]
    fn a_datagram_ends_a_frame_but_a_stream_read_does_not() {
        let frame = encode_frame(&[0x0a, 1, 2, 3]);
        let (head, tail) = frame.split_at(3);
        let mut stats = Stats::new(&[], &labels(&["udp:1", "serial:x"]));
        for src in ["udp:1", "serial:x"] {
            stats.record(&input(src, 1, head.to_vec()));
            stats.record(&input(src, 2, tail.to_vec()));
        }
        let snapshot = stats.snapshot(0);
        let gdl90 = |src| snapshot.source(src).unwrap().gdl90.clone().unwrap();
        assert_eq!(gdl90("serial:x").ids[&0x0a].count, 1);
        assert_eq!(gdl90("serial:x").bad, 0);
        assert!(gdl90("udp:1").ids.is_empty());
        assert_eq!(gdl90("udp:1").bad, 1);
    }

    #[test]
    fn a_handle_answers_which_ids_and_how_lately() {
        fn shared<T: Clone + Send + Sync>(_: &T) {}
        let clock = Clock::start();
        let handle = StatsHandle::new(Stats::new(&[], &labels(&["udp:1"])), clock);
        shared(&handle);
        handle.record(&Event {
            t: clock.now_ns(),
            ..input("udp:1", 0, encode_frame(&[0x00]))
        });
        assert_eq!(handle.gdl90_ids("udp:1"), BTreeMap::from([(0x00, 1)]));
        assert!(
            handle
                .gdl90_ids_within("udp:1", Duration::from_secs(60))
                .contains(&0)
        );
        std::thread::sleep(Duration::from_millis(20));
        assert!(
            handle
                .gdl90_ids_within("udp:1", Duration::from_millis(5))
                .is_empty()
        );
        assert!(handle.gdl90_ids("udp:2").is_empty());
        assert_eq!(handle.snapshot().source("udp:1").unwrap().events, 1);
    }
}
