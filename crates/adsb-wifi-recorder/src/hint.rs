//! The one hint for a Stratux that answers but sends no UDP.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use adsb_recorder_core::session::{Sink, StopFlag};
use adsb_recorder_core::stats::StatsHandle;

const LOOK_EVERY: Duration = Duration::from_millis(50);

const HINT: &str = "the receiver answers, but no UDP data arrives. On a Mac there are two \
                    known causes. The firewall blocks incoming connections for this program: \
                    allow it in System Settings, Network, Firewall. Or the firewall's stealth \
                    mode is on: a Stratux then gets no answer to its pings and stops sending";

/// When the receiver has answered and `udp` has given no data for `after`, says
/// so one time and returns.
pub(crate) fn watch(
    udp: &str,
    after: Duration,
    answered: &AtomicBool,
    sink: &Sink,
    stats: &StatsHandle,
    stop: &StopFlag,
) {
    let after = u64::try_from(after.as_nanos()).unwrap_or(u64::MAX);
    while !stop.is_stopped() {
        thread::sleep(LOOK_EVERY);
        if !answered.load(Ordering::SeqCst) {
            continue;
        }
        let snapshot = stats.snapshot();
        let last = snapshot.source(udp).and_then(|source| source.last_in_ns);
        // With no data at all, the silence counts from the start.
        if snapshot.at_ns.saturating_sub(last.unwrap_or(0)) >= after {
            sink.alert(Some(udp), HINT);
            return;
        }
    }
}
