use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::Method;

const RATE_LIMIT_WAITS: u8 = 3;
const DEFAULT_WAIT: u64 = 5;
const LONGEST_WAIT: u64 = 65;
const JITTER_MILLIS: u64 = 1000;
static OUTAGE_WAITS: [u64; 2] = [250, 500];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The repeats one request may still make. The server refuses a `429` before doing any work, so any request repeats it.
/// After another failure, only a request that cannot create a second resource is repeated.
#[derive(Debug)]
pub struct Retries {
    rate_limits: u8,
    outages: std::slice::Iter<'static, u64>,
    drops: u8,
}

impl Retries {
    pub fn new(method: Method, has_body: bool) -> Self {
        let read = method == Method::Get && !has_body;
        Self {
            rate_limits: RATE_LIMIT_WAITS,
            outages: if read { OUTAGE_WAITS.iter() } else { [].iter() },
            drops: u8::from(read),
        }
    }

    /// The repeats of a create whose idempotency key makes the server answer a repeat with the first result.
    pub fn keyed() -> Self {
        Self { rate_limits: RATE_LIMIT_WAITS, outages: OUTAGE_WAITS.iter(), drops: 1 }
    }

    /// How long to wait before repeating a request the server answered with `status`, or `None` to report it.
    pub fn after_status(&mut self, status: u16, retry_after: Option<&str>) -> Option<Duration> {
        match status {
            429 => {
                self.rate_limits = self.rate_limits.checked_sub(1)?;
                self.drops = 0;
                Some(rate_limit_wait(retry_after, unix_now(), entropy()))
            }
            502..=504 => self.outages.next().map(|millis| outage_wait(*millis, entropy())),
            _ => None,
        }
    }

    /// Whether to repeat a request whose connection dropped.
    pub fn after_drop(&mut self) -> bool {
        let allowed = self.drops > 0;
        self.drops = 0;
        allowed
    }

    pub fn forbid_drops(&mut self) {
        self.drops = 0;
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs())
}

fn entropy() -> u64 {
    RandomState::new().build_hasher().finish()
}

fn rate_limit_wait(retry_after: Option<&str>, now: u64, entropy: u64) -> Duration {
    jittered(Duration::from_secs(wait_seconds(retry_after, now)), JITTER_MILLIS, entropy)
}

fn outage_wait(millis: u64, entropy: u64) -> Duration {
    jittered(Duration::from_millis(millis), millis, entropy)
}

fn jittered(wait: Duration, spread_millis: u64, entropy: u64) -> Duration {
    wait + Duration::from_millis(entropy % spread_millis)
}

fn wait_seconds(retry_after: Option<&str>, now: u64) -> u64 {
    let text = retry_after.unwrap_or_default().trim();
    let seconds = text.parse().ok().or_else(|| http_date(text).map(|date| date.saturating_sub(now)));
    seconds.unwrap_or(DEFAULT_WAIT).clamp(1, LONGEST_WAIT)
}

/// Unix seconds of an HTTP date such as `Wed, 21 Oct 2026 07:28:00 GMT`.
fn http_date(text: &str) -> Option<u64> {
    let (_, date) = text.strip_suffix(" GMT")?.split_once(", ")?;
    let fields: Vec<&str> = date.split([' ', ':']).collect();
    let &[day, month, year, hour, minute, second] = fields.as_slice() else { return None };
    let number = |field: &str, limit: u64| field.parse::<u64>().ok().filter(|value| *value <= limit);
    let position = MONTHS.iter().position(|name| *name == month)?;
    let march_month = (u64::try_from(position).ok()? + 10) % 12;
    let civil_year = number(year, 9999).filter(|value| *value >= 1970)? - u64::from(march_month >= 10);
    let ordinal = (153 * march_month + 2) / 5 + number(day, 31).filter(|value| *value > 0)? - 1;
    let leap_days = civil_year / 4 - civil_year / 100 + civil_year / 400;
    let days = civil_year * 365 + leap_days + ordinal - 719_468;
    Some(days * 86_400 + number(hour, 23)? * 3600 + number(minute, 59)? * 60 + number(second, 60)?)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::Duration;

    use super::{Retries, http_date, outage_wait, rate_limit_wait, wait_seconds};
    use crate::Method;

    #[test]
    fn waits_follow_retry_after_within_sixty_five_seconds() {
        let now = 1_792_567_670;
        let cases = [("7", 7), ("0", 1), ("60", 60), ("120", 65), (" 16 ", 16), ("soon", 5), ("", 5)];
        for (header, want) in cases {
            assert_eq!(wait_seconds(Some(header), now), want, "{header}");
        }
        assert_eq!(wait_seconds(None, now), 5);
        assert_eq!(http_date("Wed, 21 Oct 2026 07:28:00 GMT"), Some(now + 10));
        assert_eq!(wait_seconds(Some("Wed, 21 Oct 2026 07:28:00 GMT"), now), 10);
        assert_eq!(wait_seconds(Some("Wed, 21 Oct 2026 07:28:00 GMT"), now + 60), 1);
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(http_date("Thu, 29 Feb 2024 00:00:00 GMT"), Some(1_709_164_800));
        for bad in ["Wed, 0 Oct 2026 07:28:00 GMT", "Wed, 21 Foo 2026 07:28:00 GMT", "21 Oct 2026"] {
            assert_eq!(http_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn jitter_only_lengthens_a_wait_and_spreads_callers() {
        let millis = |header, entropy| rate_limit_wait(Some(header), 0, entropy).as_millis();
        assert_eq!([0, 250, 999, 1000].map(|entropy| millis("60", entropy)), [60_000, 60_250, 60_999, 60_000]);
        assert_eq!(millis("120", 999), 65_999);
        let wait = |_: u8| Retries::new(Method::Patch, true).after_status(429, Some("60"));
        let waits: HashSet<Duration> = (0..20).filter_map(wait).collect();
        assert!(waits.len() > 1, "{waits:?}");
        assert!(waits.iter().all(|wait| wait.as_secs() == 60), "{waits:?}");
    }

    #[test]
    fn outage_waits_vary_between_one_and_two_times_their_base() {
        let millis = |base, entropy| outage_wait(base, entropy).as_millis();
        assert_eq!([0, 100, 249, 250].map(|entropy| millis(250, entropy)), [250, 350, 499, 250]);
        assert_eq!([0, 499, 500].map(|entropy| millis(500, entropy)), [500, 999, 500]);
        for status in [502, 503, 504] {
            let waits_of = |_: u8| {
                let mut retries = Retries::new(Method::Get, false);
                [(); 2].map(|()| retries.after_status(status, None).unwrap().as_millis())
            };
            let waits: Vec<[u128; 2]> = (0..20).map(waits_of).collect();
            for (attempt, base) in [250, 500].into_iter().enumerate() {
                let spread: HashSet<u128> = waits.iter().map(|wait| wait[attempt]).collect();
                assert!(spread.len() > 1, "{status}: {spread:?}");
                assert!(spread.iter().all(|wait| (base..base * 2).contains(wait)), "{status}: {spread:?}");
            }
        }
    }

    #[test]
    fn a_rate_limit_repeats_any_request_and_other_failures_only_reads() {
        let repeats = |method, has_body, status| {
            let mut retries = Retries::new(method, has_body);
            std::iter::from_fn(|| retries.after_status(status, Some("1"))).count()
        };
        assert_eq!([429, 502, 503, 504].map(|status| repeats(Method::Get, false, status)), [3, 2, 2, 2]);
        assert_eq!([429, 503].map(|status| repeats(Method::Delete, false, status)), [3, 0]);
        for status in [400, 401, 403, 404, 422, 500] {
            assert_eq!(repeats(Method::Get, false, status), 0, "{status}");
        }
        for method in [Method::Post, Method::Put, Method::Patch, Method::Delete] {
            assert_eq!([429, 500, 503].map(|status| repeats(method, true, status)), [3, 0, 0], "{method:?}");
            assert!(!Retries::new(method, false).after_drop(), "{method:?}");
        }
        let mut read = Retries::new(Method::Get, false);
        assert_eq!((read.after_drop(), read.after_drop()), (true, false));
    }

    #[test]
    fn a_keyed_create_repeats_only_transient_failures() {
        let repeats = |status| {
            let mut retries = Retries::keyed();
            std::iter::from_fn(|| retries.after_status(status, Some("1"))).count()
        };
        assert_eq!([429, 502, 503, 504, 400, 409, 500].map(repeats), [3, 2, 2, 2, 0, 0, 0]);
        let mut create = Retries::keyed();
        assert_eq!((create.after_drop(), create.after_drop()), (true, false));
    }
}
