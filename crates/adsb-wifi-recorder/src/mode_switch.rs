//! The Sentry's mode switch: the one thing that a recorder sends that changes a
//! receiver. The family's design document has it under "The Sentry's mode
//! switch".

use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use adsb_recorder_core::gdl90::HEARTBEAT_ID;
use adsb_recorder_core::record::Level;
use adsb_recorder_core::session::{Sink, StatusMode, StopFlag};
use adsb_recorder_core::stats::StatsHandle;

use crate::http;
use crate::profile::ModeSwitch;

/// How often the stream is looked at.
const LOOK_EVERY: Duration = Duration::from_millis(50);

pub(crate) struct Switcher {
    pub address: SocketAddr,
    pub switch: ModeSwitch,
    /// The label of the UDP source.
    pub udp: String,
    /// How long data must come with no heartbeat before the switch is sent.
    pub wait: Duration,
    pub keep_mode: bool,
    pub screen: StatusMode,
    pub sink: Sink,
    pub stats: StatsHandle,
    pub stop: StopFlag,
    /// Set when a request to turn the mode on was sent. Also when its answer
    /// is bad or missing: the receiver can have done it all the same.
    pub turned_on: AtomicBool,
}

impl Switcher {
    /// Looks at the UDP stream and sends the switch when it is due, until the
    /// stop flag is set.
    pub fn watch(&self) {
        let wait = u64::try_from(self.wait.as_nanos()).unwrap_or(u64::MAX);
        let mut judge = Judge::default();
        while !self.stop.is_stopped() {
            thread::sleep(LOOK_EVERY);
            let snapshot = self.stats.snapshot();
            let Some(udp) = snapshot.source(&self.udp) else {
                continue;
            };
            let data = udp.first_in_ns.zip(udp.last_in_ns);
            let heartbeat = udp
                .gdl90
                .as_ref()
                .and_then(|gdl90| gdl90.ids.get(&HEARTBEAT_ID))
                .map(|id| id.last_ns);
            if judge.is_due(snapshot.at_ns, data, heartbeat, wait) && !self.stop.is_stopped() {
                self.turn_on();
                judge.sent = self.sink.now_ns();
            }
        }
    }

    fn turn_on(&self) {
        let body = self.switch.on;
        // Not cut short by the stop flag: the answer must be in before the mode
        // can be turned off again, or the two could pass each other.
        let exchange = self.post(body);
        let text = if exchange.ok {
            let after = if self.keep_mode {
                "it stays on, because of --keep-mode"
            } else {
                "it is turned off again when the recording stops"
            };
            format!(
                "no GDL 90 heartbeat: sent {body}, which turns the Sentry's Compatibility \
                 Mode on; {after}"
            )
        } else if exchange.sent {
            format!(
                "no GDL 90 heartbeat: sent {body}, but the Sentry's answer does not say that \
                 it worked"
            )
        } else {
            format!("no GDL 90 heartbeat, but {body} could not be sent")
        };
        if exchange.sent {
            self.turned_on.store(true, Ordering::SeqCst);
        }
        self.sink.alert(Some(&self.src()), text);
    }

    /// Puts the Sentry back as it was, if this recording turned the mode on.
    /// Call it when [`Switcher::watch`] has returned.
    pub fn restore(&self) {
        if !self.turned_on.load(Ordering::SeqCst) {
            return;
        }
        if self.keep_mode {
            let text = "--keep-mode: the Sentry is left in Compatibility Mode";
            self.sink.note(Level::Info, Some(&self.src()), text);
            return;
        }
        // The status line has ended and the answer can take seconds: without a
        // word, a second Ctrl-C would come, which ends the process at once.
        if self.screen != StatusMode::Quiet {
            let _ = writeln!(
                io::stderr(),
                "turning the Sentry's Compatibility Mode off again: do not press Ctrl-C"
            );
        }
        let body = self.switch.off;
        let text = if self.post(body).ok {
            format!("sent {body}: the Sentry is as it was before")
        } else {
            format!("could not turn the Compatibility Mode off again with {body}")
        };
        self.sink.alert(Some(&self.src()), text);
    }

    fn post(&self, body: &str) -> http::Exchange {
        let path = self.switch.path;
        http::exchange(self.address, "POST", path, Some(body), &self.sink, None)
    }

    fn src(&self) -> String {
        format!("http:POST {}", self.switch.path)
    }
}

/// Says when the switch is due. All times are nanoseconds since the start.
#[derive(Debug, Default)]
struct Judge {
    /// When the stream that is judged began.
    stream_began: u64,
    last_data: Option<u64>,
    /// When the switch was last sent.
    sent: u64,
}

impl Judge {
    /// `data` is the times of the first and of the last data. The switch is due
    /// when data has come for `wait` with no heartbeat in it, counted from the
    /// start of the stream, the last heartbeat or the last sending, whichever
    /// is latest.
    fn is_due(
        &mut self,
        now: u64,
        data: Option<(u64, u64)>,
        heartbeat: Option<u64>,
        wait: u64,
    ) -> bool {
        let Some((first, last)) = data else {
            return false;
        };
        match self.last_data {
            None => self.stream_began = first,
            // A stream that comes back after a silence, as from a receiver that
            // was switched off and on, gets its full wait again.
            Some(before) if last.saturating_sub(before) >= wait => self.stream_began = last,
            Some(_) => {}
        }
        self.last_data = Some(last);
        let since = self.stream_began.max(heartbeat.unwrap_or(0)).max(self.sent);
        now.saturating_sub(since) >= wait && now.saturating_sub(last) < wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: u64 = 8;

    #[test]
    fn no_data_is_never_due() {
        assert!(!Judge::default().is_due(100, None, None, WAIT));
    }

    #[test]
    fn data_with_no_heartbeat_is_due_after_the_wait() {
        let mut judge = Judge::default();
        assert!(!judge.is_due(1, Some((1, 1)), None, WAIT));
        assert!(!judge.is_due(8, Some((1, 8)), None, WAIT));
        assert!(judge.is_due(9, Some((1, 9)), None, WAIT));
    }

    #[test]
    fn a_stream_that_starts_late_gets_the_whole_wait() {
        let mut judge = Judge::default();
        // Its heartbeat may still be on the way.
        assert!(!judge.is_due(8, Some((7, 8)), None, WAIT));
        assert!(!judge.is_due(20, Some((7, 20)), Some(9), 12));
    }

    #[test]
    fn a_heartbeat_holds_the_switch_back_until_it_is_lost() {
        let mut judge = Judge::default();
        assert!(!judge.is_due(10, Some((1, 10)), Some(10), WAIT));
        assert!(!judge.is_due(17, Some((1, 17)), Some(10), WAIT));
        assert!(judge.is_due(18, Some((1, 18)), Some(10), WAIT));
    }

    #[test]
    fn a_stream_that_stopped_is_not_judged() {
        let mut judge = Judge::default();
        assert!(!judge.is_due(2, Some((1, 2)), Some(2), WAIT));
        assert!(!judge.is_due(30, Some((1, 2)), Some(2), WAIT));
        // It comes back, with no heartbeat yet: the wait starts anew.
        assert!(!judge.is_due(31, Some((1, 31)), Some(2), WAIT));
        assert!(!judge.is_due(38, Some((1, 38)), Some(2), WAIT));
        assert!(judge.is_due(39, Some((1, 39)), Some(2), WAIT));
    }

    #[test]
    fn after_a_sending_the_switch_waits_again() {
        let mut judge = Judge::default();
        assert!(!judge.is_due(1, Some((1, 1)), None, WAIT));
        assert!(!judge.is_due(5, Some((1, 5)), None, WAIT));
        assert!(judge.is_due(9, Some((1, 9)), None, WAIT));
        judge.sent = 9;
        assert!(!judge.is_due(16, Some((1, 16)), None, WAIT));
        assert!(judge.is_due(17, Some((1, 17)), None, WAIT));
    }
}
