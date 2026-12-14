//! When and how soon to reconnect after a session ends.
//!
//! Every end is retried, whatever the server or network said: servers word their kicks
//! however they like, the delays grow, and the user can switch it off. The exception is
//! being kicked because the account logged in somewhere else, where coming back would
//! throw the user out of their own game. Delays grow exponentially up to a cap, with
//! jitter so that many clients don't all reconnect at the same moment after a restart.

use std::time::Duration;

use mvmcc_proto::random_bytes_16;

/// The disconnect sent when the same account joins again ("You logged in from another
/// location").
pub const DUPLICATE_LOGIN_KEY: &str = "multiplayer.disconnect.duplicate_login";

/// How long a session has to last in play before the backoff starts over. A server that
/// kicks right after each join is then retried ever more slowly, not every 2 s.
pub const STABLE_AFTER: Duration = Duration::from_secs(60);

/// The reconnect schedule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backoff {
    /// The delay before the first retry.
    pub first: Duration,
    /// No delay is longer than this (before jitter).
    pub max: Duration,
    /// Each delay is moved by up to this fraction either way, at random (0.0 to 1.0).
    pub jitter: f64,
    /// How many retries before giving up; `None` keeps trying.
    pub attempts: Option<u32>,
}

impl Default for Backoff {
    /// 2 s, doubling to at most 60 s, ±20 %, without end.
    fn default() -> Self {
        Self {
            first: Duration::from_secs(2),
            max: Duration::from_secs(60),
            jitter: 0.2,
            attempts: None,
        }
    }
}

impl Backoff {
    /// The delay before retry number `attempt` (counted from 1), or `None` when the
    /// retries are used up.
    pub fn delay(&self, attempt: u32) -> Option<Duration> {
        let bytes = random_bytes_16();
        let unit =
            u64::from_le_bytes(bytes[..8].try_into().expect("8 bytes")) as f64 / u64::MAX as f64;
        self.delay_at(attempt, unit)
    }

    /// [`Backoff::delay`] with the random draw given: `unit` in 0.0..=1.0, where 0.5
    /// means no jitter.
    pub fn delay_at(&self, attempt: u32, unit: f64) -> Option<Duration> {
        if attempt == 0 || self.attempts.is_some_and(|max| attempt > max) {
            return None;
        }
        let doublings = (attempt - 1).min(31);
        let base = self.first.saturating_mul(1u32 << doublings).min(self.max);
        let jitter = self.jitter.clamp(0.0, 1.0);
        let factor = 1.0 + jitter * (unit.clamp(0.0, 1.0) * 2.0 - 1.0);
        Some(base.mul_f64(factor))
    }
}

/// A ban or a whitelist refusal: asking again every minute gets nowhere and can get an
/// address flagged. Only vanilla's wording has a key; a plugin's own message is retried.
pub fn barred_kick(key: Option<&str>) -> bool {
    key.is_some_and(|key| {
        key.starts_with("multiplayer.disconnect.banned")
            || key == "multiplayer.disconnect.not_whitelisted"
    })
}

/// False when reconnecting would fight the user's own login elsewhere, or when the
/// server has banned or not whitelisted us. `key` is the reason's translation key
/// ([`crate::Event::Kicked`]'s `key`).
pub fn retryable_kick(key: Option<&str>) -> bool {
    key != Some(DUPLICATE_LOGIN_KEY) && !barred_kick(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MID: f64 = 0.5;

    #[test]
    fn delays_double_up_to_the_cap() {
        let backoff = Backoff::default();
        let secs: Vec<u64> = (1..=8)
            .map(|n| backoff.delay_at(n, MID).unwrap().as_secs())
            .collect();
        assert_eq!(secs, [2, 4, 8, 16, 32, 60, 60, 60]);
        // Far past any sensible count: still the cap, no overflow.
        assert_eq!(backoff.delay_at(1_000, MID), Some(Duration::from_secs(60)));
    }

    #[test]
    fn jitter_spreads_each_delay_within_its_fraction() {
        let backoff = Backoff::default();
        assert_eq!(backoff.delay_at(3, 0.0), Some(Duration::from_millis(6_400)));
        assert_eq!(backoff.delay_at(3, 1.0), Some(Duration::from_millis(9_600)));
        // Random draws stay inside the band and don't all land in one place.
        let draws: Vec<Duration> = (0..200).map(|_| backoff.delay(3).unwrap()).collect();
        assert!(draws
            .iter()
            .all(|d| (Duration::from_millis(6_400)..=Duration::from_millis(9_600)).contains(d)));
        let lowest = draws.iter().min().unwrap();
        let highest = draws.iter().max().unwrap();
        assert!(
            *highest - *lowest > Duration::from_secs(2),
            "{lowest:?}..{highest:?}"
        );
    }

    #[test]
    fn a_limited_backoff_gives_up() {
        let backoff = Backoff {
            attempts: Some(3),
            ..Backoff::default()
        };
        assert!(backoff.delay_at(3, MID).is_some());
        assert_eq!(backoff.delay_at(4, MID), None);
        assert_eq!(backoff.delay_at(0, MID), None);
    }

    #[test]
    fn bans_whitelists_and_a_login_elsewhere_are_not_retried() {
        assert!(!retryable_kick(Some(DUPLICATE_LOGIN_KEY)));
        for key in [
            "multiplayer.disconnect.banned",
            "multiplayer.disconnect.banned.reason",
            "multiplayer.disconnect.banned.expiration",
            "multiplayer.disconnect.banned_ip.reason",
            "multiplayer.disconnect.banned_ip.expiration",
            "multiplayer.disconnect.not_whitelisted",
        ] {
            assert!(!retryable_kick(Some(key)), "{key}");
            assert!(barred_kick(Some(key)), "{key}");
        }
        assert!(!barred_kick(Some("multiplayer.disconnect.server_full")));
        assert!(retryable_kick(Some(
            "multiplayer.disconnect.server_shutdown"
        )));
        assert!(retryable_kick(None));
    }
}
