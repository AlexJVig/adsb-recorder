//! The clock of a recording, and the little date arithmetic that it needs.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// The clock of one recording.
///
/// The wall-clock time is read one time, at the start. All later times come
/// from a clock that never goes back, so a wrong or changed wall clock cannot
/// spoil them. The value is small and `Copy`: each thread can have its own.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    start: Instant,
    started_unix_ms: u64,
}

impl Clock {
    /// Starts a clock now.
    pub fn start() -> Clock {
        Clock {
            start: Instant::now(),
            started_unix_ms: unix_ms_now(),
        }
    }

    /// Nanoseconds since the start.
    pub fn now_ns(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// The wall-clock time of the start, in milliseconds since 1970 UTC.
    pub fn started_unix_ms(&self) -> u64 {
        self.started_unix_ms
    }

    /// The wall-clock time of the start as RFC 3339 text, for example
    /// `2026-12-23T18:04:05.123Z`.
    pub fn started_utc(&self) -> String {
        rfc3339_utc(self.started_unix_ms)
    }
}

/// The wall-clock time now, in milliseconds since 1970 UTC. A wall clock set
/// before 1970 gives 0.
pub fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A time in milliseconds since 1970 UTC as RFC 3339 text, in UTC, with
/// milliseconds.
pub fn rfc3339_utc(unix_ms: u64) -> String {
    let t = CivilTime::from_unix_ms(unix_ms);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        t.year, t.month, t.day, t.hour, t.minute, t.second, t.millisecond
    )
}

/// The usual name of a recording file:
/// `adsb-<profile>-<YYYYMMDD>-<HHMMSS>Z.jsonl`, with the UTC time.
///
/// Any character of the profile that is not an ASCII letter, a digit, `-`, `_`
/// or `.` becomes `-`, so that the name never leads into another folder.
pub fn default_file_name(profile: &str, unix_ms: u64) -> String {
    let profile: String = profile
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let t = CivilTime::from_unix_ms(unix_ms);
    format!(
        "adsb-{profile}-{:04}{:02}{:02}-{:02}{:02}{:02}Z.jsonl",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

struct CivilTime {
    year: u64,
    month: u64,
    day: u64,
    hour: u64,
    minute: u64,
    second: u64,
    millisecond: u64,
}

impl CivilTime {
    fn from_unix_ms(unix_ms: u64) -> CivilTime {
        let seconds = unix_ms / 1000;
        let in_day = seconds % 86_400;
        let (year, month, day) = civil_from_days(seconds / 86_400);
        CivilTime {
            year,
            month,
            day,
            hour: in_day / 3600,
            minute: in_day / 60 % 60,
            second: in_day % 60,
            millisecond: unix_ms % 1000,
        }
    }
}

/// The Gregorian date of a day counted from 1970-01-01.
///
/// The count is moved to start on 1 March of year 0, so that the leap day is
/// the last day of a year and the months have a regular pattern.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_of_known_times() {
        let cases = [
            (0, "1970-01-01T00:00:00.000Z"),
            (951_782_400_000, "2000-02-29T00:00:00.000Z"),
            (951_868_800_000, "2000-03-01T00:00:00.000Z"),
            (1_709_210_096_007, "2024-02-29T12:34:56.007Z"),
            (1_798_049_045_123, "2026-12-23T18:04:05.123Z"),
            (1_798_761_599_999, "2026-12-31T23:59:59.999Z"),
            (1_798_761_600_000, "2027-01-01T00:00:00.000Z"),
            // 2100 is not a leap year.
            (4_107_542_399_000, "2100-02-28T23:59:59.000Z"),
            (4_107_542_400_000, "2100-03-01T00:00:00.000Z"),
        ];
        for (unix_ms, text) in cases {
            assert_eq!(rfc3339_utc(unix_ms), text, "{unix_ms}");
        }
    }

    #[test]
    fn every_day_follows_the_day_before() {
        let lengths = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let (mut year, mut month, mut day) = (1970u64, 1u64, 1u64);
        for days in 0..200_000 {
            assert_eq!(civil_from_days(days), (year, month, day));
            let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
            let length = lengths[month as usize - 1] + u64::from(leap && month == 2);
            day += 1;
            if day > length {
                day = 1;
                month += 1;
            }
            if month > 12 {
                month = 1;
                year += 1;
            }
        }
    }

    #[test]
    fn file_name_has_the_utc_time_and_a_safe_profile() {
        assert_eq!(
            default_file_name("stratux", 1_798_049_045_123),
            "adsb-stratux-20261223-180405Z.jsonl"
        );
        assert_eq!(
            default_file_name("../a b", 0),
            "adsb-..-a-b-19700101-000000Z.jsonl"
        );
    }

    #[test]
    fn clock_does_not_go_back() {
        let clock = Clock::start();
        let first = clock.now_ns();
        let second = clock.now_ns();
        assert!(second >= first);
        assert_eq!(clock.started_utc(), rfc3339_utc(clock.started_unix_ms()));
    }
}
