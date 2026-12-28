//! Wrong second-step codes, counted for the account (Node's
//! `TwoFactorWrongCodes`).
//!
//! The attempt limits ([`crate::attempt_limits`]) count what one client
//! tries. This count holds the account itself, wherever its codes come from:
//!
//! - It is asked only once the first step has passed, so nobody without the
//!   password or a working sign-in link can make an account's owner wait.
//! - The first few wrong codes in a row cost nothing. After that each next
//!   code waits: a minute, twice as long after each further wrong one, never
//!   longer than an hour. While the account waits no code is checked, right or
//!   wrong.
//! - A code is counted before it is checked, in one step, so two sent at the
//!   same moment are two in a row, never two inside one wait.
//! - A sign-in that passes its second step forgets them all, as a new password
//!   and a reset of two-factor authentication do; so does a day without one.
//!
//! Authenticator codes and backup codes are counted apart: a backup code is
//! what somebody turns to when their app stopped working, and must not find
//! that way back in waiting. A security key's answer cannot be guessed, so it
//! is not counted.
//!
//! When the count cannot be kept no code is checked: it is what bounds the
//! guesses.

use ou_cache::{AtomicCacheBackend, AttemptPace, CacheBackend, LocalCacheBackend, PacedAttempt};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How an account's wrong codes are paced.
pub const WRONG_CODES_PACE: AttemptPace = AttemptPace {
    before_waiting: 5,
    first_wait: Duration::from_secs(60),
    longest_wait: Duration::from_secs(60 * 60),
    forgotten_after: Duration::from_secs(24 * 60 * 60),
};

/// The owner is emailed about wrong codes at most once in this long.
const OWNER_TOLD_AT_MOST_ONCE_IN: Duration = Duration::from_secs(24 * 60 * 60);

/// How often a lost count is logged.
const UNAVAILABLE_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// How many entries the count kept in this process may hold.
const LOCAL_ENTRIES: u64 = 100_000;

/// The codes that are counted, each kind on a count of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TwoFactorCodeKind {
    /// A six digit code from an authenticator app.
    AuthenticatorCode,
    /// A single-use backup code.
    BackupCode,
}

impl TwoFactorCodeKind {
    /// What the answer to a code sent during a wait says. Only somebody who
    /// just proved the account's first step reads it.
    pub fn waiting_message(self, wait_seconds: u64) -> String {
        let wait = describe_wait(wait_seconds);
        match self {
            Self::AuthenticatorCode => format!("Too many wrong codes have been entered for this account. Please wait {wait} before you try another code, or use a backup code. If you did not enter these codes, reset your password."),
            Self::BackupCode => format!("Too many wrong backup codes have been entered for this account. Please wait {wait} before you try another one. If you did not enter these codes, reset your password."),
        }
    }

    const fn key_part(self) -> &'static str {
        match self {
            Self::AuthenticatorCode => "authenticator-code",
            Self::BackupCode => "backup-code",
        }
    }
}

/// "1 minute", "16 minutes", "1 hour": a wait as a person reads it.
fn describe_wait(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60).max(1);
    if minutes >= 60 {
        let hours = minutes.div_ceil(60);
        return plural(hours, "hour");
    }
    plural(minutes, "minute")
}

fn plural(count: u64, unit: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{s}")
}

/// Whether a code may be checked now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeCheck {
    /// It may, and counts as a wrong one until the sign-in passes.
    Allowed {
        /// The wrong codes in a row, with this one.
        wrong_codes_in_a_row: u64,
    },
    /// Too many wrong ones came before it.
    Waiting {
        /// Seconds until the next one is checked.
        wait_seconds: u64,
    },
    /// The count cannot be kept.
    Unavailable,
}

/// The cache the counts are kept in, shared by every server.
pub trait WrongCodeCache: CacheBackend + AtomicCacheBackend + std::fmt::Debug {}

impl<C: CacheBackend + AtomicCacheBackend + std::fmt::Debug> WrongCodeCache for C {}

/// The wrong codes of every account.
#[derive(Debug)]
pub struct TwoFactorWrongCodes {
    cache: Arc<dyn WrongCodeCache>,
    unavailable_logged_at: Mutex<Option<Instant>>,
}

impl Default for TwoFactorWrongCodes {
    /// Counted in this process: a deployment of more than one server gives
    /// [`TwoFactorWrongCodes::new`] the cache they share.
    fn default() -> Self {
        Self::new(Arc::new(LocalCacheBackend::new(LOCAL_ENTRIES)))
    }
}

impl TwoFactorWrongCodes {
    /// Wrong codes counted in `cache`.
    pub fn new(cache: Arc<dyn WrongCodeCache>) -> Self {
        Self {
            cache,
            unavailable_logged_at: Mutex::new(None),
        }
    }

    /// Asked before a code of `kind` is checked at `now_ms`, once the first
    /// step has passed: counts it as one more wrong code, unless the account
    /// is waiting.
    pub async fn start_check(
        &self,
        kind: TwoFactorCodeKind,
        user_id: &str,
        now_ms: i64,
    ) -> CodeCheck {
        let key = count_key(kind, user_id);
        match self
            .cache
            .start_paced_attempt(&key, now_ms, &WRONG_CODES_PACE)
            .await
        {
            Ok(PacedAttempt::Allowed { in_a_row, .. }) => CodeCheck::Allowed {
                wrong_codes_in_a_row: in_a_row,
            },
            Ok(PacedAttempt::Waiting { left, .. }) => CodeCheck::Waiting {
                wait_seconds: u64::try_from(left.as_millis().div_ceil(1_000))
                    .unwrap_or(u64::MAX)
                    .max(1),
            },
            Err(error) => {
                self.log_unavailable(&error);
                CodeCheck::Unavailable
            }
        }
    }

    /// Forgets the account's wrong codes, of both kinds. Never fails what it
    /// follows: a count that cannot be cleared is forgotten in a day.
    pub async fn forget(&self, user_id: &str) {
        for key in count_keys(user_id) {
            if let Err(error) = self.cache.delete(&key).await {
                tracing::warn!(%error, user_id, "An account's wrong two-factor codes could not be forgotten.");
            }
        }
    }

    /// Whether to email the account's owner now: once the waits have begun,
    /// and at most once a day.
    pub async fn should_tell_owner(&self, user_id: &str, wrong_codes_in_a_row: u64) -> bool {
        if wrong_codes_in_a_row < u64::from(WRONG_CODES_PACE.before_waiting) {
            return false;
        }
        let told = self
            .cache
            .set_if_absent(
                &key_of(user_id, "owner-told"),
                "1".to_string(),
                OWNER_TOLD_AT_MOST_ONCE_IN,
            )
            .await;
        told.unwrap_or_else(|error| {
            self.log_unavailable(&error);
            false
        })
    }

    /// Once a minute at most: whatever broke the cache broke it for every
    /// sign-in.
    fn log_unavailable(&self, error: &ou_cache::CacheError) {
        let mut logged_at = self.unavailable_logged_at.lock();
        if logged_at.is_none_or(|at| at.elapsed() >= UNAVAILABLE_LOG_INTERVAL) {
            *logged_at = Some(Instant::now());
            tracing::warn!(%error, "Wrong two-factor codes cannot be counted, so no code is checked.");
        }
    }
}

/// The keys of an account's counts, one for each kind of code.
pub fn count_keys(user_id: &str) -> [String; 2] {
    [
        count_key(TwoFactorCodeKind::AuthenticatorCode, user_id),
        count_key(TwoFactorCodeKind::BackupCode, user_id),
    ]
}

fn count_key(kind: TwoFactorCodeKind, user_id: &str) -> String {
    key_of(user_id, kind.key_part())
}

/// An account's keys share the hash tag of its id, so a Valkey cluster keeps
/// them together.
fn key_of(user_id: &str, part: &str) -> String {
    let user_id = user_id.to_ascii_lowercase();
    format!("identity:two-factor-wrong-codes:{{{user_id}}}:{part}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_said_as_a_person_reads_it() {
        for (seconds, words) in [
            (0, "1 minute"),
            (60, "1 minute"),
            (61, "2 minutes"),
            (960, "16 minutes"),
            (3_540, "59 minutes"),
            (3_541, "1 hour"),
            (3_601, "2 hours"),
        ] {
            assert_eq!(describe_wait(seconds), words, "{seconds}");
        }
    }

    #[test]
    fn an_accounts_keys_are_the_ones_node_wrote() {
        let id = "8A1B2C3D-4E5F-4061-8273-94A5B6C7D8E9";
        let tagged = "identity:two-factor-wrong-codes:{8a1b2c3d-4e5f-4061-8273-94a5b6c7d8e9}";
        assert_eq!(
            count_keys(id),
            [
                format!("{tagged}:authenticator-code"),
                format!("{tagged}:backup-code")
            ]
        );
        assert_eq!(key_of(id, "owner-told"), format!("{tagged}:owner-told"));
    }
}
