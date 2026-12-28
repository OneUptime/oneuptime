//! Failed sign-ins to existing accounts, into the audit log, without telling anyone else (Node's
//! `FailedSignInAuditLog`, issue #6788).
//!
//! The sign-in routes call [`FailedSignIns::record`] once they know an attempt on an existing
//! account failed. Whatever happens here:
//!
//! - The person signing in learns nothing. `record` returns at once and does its work after the
//!   answer ([`AfterAnswer`]): the count, the reads of the account's projects and the write run
//!   on their own, and whatever they find or however they fail changes neither the answer nor
//!   how long it takes. An attempt on an address nobody has is never recorded, so an answer that
//!   waited for the audit log would tell a stranger the account exists. Nothing the person typed
//!   is kept - only why it failed, how they tried, and where the request came from.
//! - A flood cannot fill the audit log. The account itself is counted, wherever its attempts come
//!   from, in one step on the cache ([`AtomicCacheBackend::count_failed_sign_in`]): the first
//!   [`FAILED_SIGN_INS_RECORDED_PER_WINDOW`] of each window are recorded one by one, and the rest
//!   are counted for the account's next entry, which says how many attempts it stands for and
//!   when the first of them was.
//! - Nothing is counted where nothing records: a server without the Enterprise Edition's audit
//!   log has no [`FailedSignIns`], and an attempt costs it no cache call. With the cache
//!   unreachable nothing is recorded: the bound cannot be kept.

use crate::after_answer::AfterAnswer;
use crate::request_origin::{RequestOrigin, SignInMethod};
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, FailedSignInBound};
use ou_db_pg::session_audit::{SignInFailureAuditEvent, SignInFailureReason};
use ou_db_pg::AuditEmitter;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// An account's attempts recorded one by one in each window
/// (`FAILED_SIGN_INS_RECORDED_PER_WINDOW`).
pub const FAILED_SIGN_INS_RECORDED_PER_WINDOW: u64 = 10;

/// The window those are counted in, from the first of them (`FAILED_SIGN_IN_WINDOW_IN_MINUTES`).
pub const FAILED_SIGN_IN_WINDOW: Duration = Duration::from_secs(60 * 60);

/// How long after its last attempt an account's count is forgotten
/// (`FAILED_SIGN_IN_COUNT_KEPT_FOR_DAYS`).
pub const FAILED_SIGN_IN_COUNT_KEPT_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// How an account's failed attempts are bounded.
pub const FAILED_SIGN_IN_BOUND: FailedSignInBound = FailedSignInBound {
    window: FAILED_SIGN_IN_WINDOW,
    recorded_per_window: FAILED_SIGN_INS_RECORDED_PER_WINDOW,
    kept_for: FAILED_SIGN_IN_COUNT_KEPT_FOR,
};

/// How often a recording that fails may be logged: whatever broke it broke it for every failed
/// sign-in, and a line per attempt would bury the incident.
const FAILURE_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// An account's count, under the hash tag of its id: on a Valkey cluster it lives on one node,
/// as every key of the account's does (`FailedSignInAuditLog.getKey`).
pub fn failed_sign_in_key(user_id: Uuid) -> String {
    format!("audit-log:failed-sign-ins:{{{user_id}}}")
}

/// A cache an account's failed attempts are counted in.
pub trait FailedSignInCache: AtomicCacheBackend + std::fmt::Debug {}

impl<C: AtomicCacheBackend + std::fmt::Debug> FailedSignInCache for C {}

/// How a failed attempt tried to sign in (`SessionSignIn`): a password, a link, or single
/// sign-on and its provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptedSignIn {
    /// The way in.
    pub method: SignInMethod,
    /// The single sign-on provider's name.
    pub sso_provider_name: Option<String>,
    /// The project whose own provider it is.
    pub sso_project_id: Option<Uuid>,
}

impl AttemptedSignIn {
    /// An attempt by `method`, with no provider.
    pub const fn by(method: SignInMethod) -> Self {
        Self {
            method,
            sso_provider_name: None,
            sso_project_id: None,
        }
    }

    /// An attempt through a single sign-on provider, a project's own when `project_id` says.
    pub fn through(method: SignInMethod, provider: Option<&str>, project_id: Option<Uuid>) -> Self {
        Self {
            method,
            sso_provider_name: provider
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string),
            sso_project_id: project_id,
        }
    }
}

/// Where failed sign-ins are counted and who records them: the Enterprise Edition's audit log.
#[derive(Clone)]
pub struct FailedSignIns {
    recorder: Arc<dyn AuditEmitter>,
    cache: Arc<dyn FailedSignInCache>,
    failure_logged_at: Arc<Mutex<Option<Instant>>>,
}

impl std::fmt::Debug for FailedSignIns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FailedSignIns").finish_non_exhaustive()
    }
}

impl FailedSignIns {
    /// Failed sign-ins counted in `cache`, which every server shares, and recorded by `recorder`.
    pub fn new(recorder: Arc<dyn AuditEmitter>, cache: Arc<dyn FailedSignInCache>) -> Self {
        Self {
            recorder,
            cache,
            failure_logged_at: Arc::new(Mutex::new(None)),
        }
    }

    /// Records a failed attempt on the account `user_id` once the route that refused it has
    /// answered (`FailedSignInAuditLog.record`): returns at once, and nothing it does reaches
    /// the answer. Only where the request came from is kept now.
    pub fn record(
        &self,
        after_answer: &AfterAnswer,
        user_id: &str,
        reason: SignInFailureReason,
        sign_in: AttemptedSignIn,
        origin: &RequestOrigin,
    ) {
        let Ok(user_id) = Uuid::parse_str(user_id) else {
            return;
        };
        let (this, origin) = (self.clone(), origin.clone());
        after_answer.run(async move {
            this.record_now(user_id, reason, sign_in, origin, Utc::now())
                .await;
        });
    }

    /// The work [`Self::record`] leaves for after the answer (`recordNow`): the count, and the
    /// entry when the count lets it through. Never fails.
    pub async fn record_now(
        &self,
        user_id: Uuid,
        reason: SignInFailureReason,
        sign_in: AttemptedSignIn,
        origin: RequestOrigin,
        now: DateTime<Utc>,
    ) {
        let key = failed_sign_in_key(user_id);
        let counted = self
            .cache
            .count_failed_sign_in(&key, now.timestamp_millis(), &FAILED_SIGN_IN_BOUND)
            .await;
        let count = match counted {
            Ok(count) => count,
            Err(error) => {
                self.log_failure(&error);
                return;
            }
        };
        if !count.is_recorded {
            return;
        }
        let first_failed_at = (count.attempts > 1)
            .then(|| DateTime::from_timestamp_millis(count.first_attempt_at_ms))
            .flatten();
        let event = SignInFailureAuditEvent {
            user_id,
            attempt_id: Uuid::new_v4(),
            reason,
            sign_in_method: Some(sign_in.method.as_str().to_string()),
            sso_provider: sign_in.sso_provider_name,
            sso_project_id: sign_in.sso_project_id,
            device: origin.device,
            ip_address: origin.ip_address,
            location: origin.location,
            failed_attempts: count.attempts,
            first_failed_at,
        };
        self.recorder.record_sign_in_failures(vec![event]).await;
    }

    /// Logs a recording that failed, once a minute at most.
    fn log_failure(&self, error: &dyn std::fmt::Display) {
        let mut logged_at = self.failure_logged_at.lock();
        if logged_at.is_some_and(|at| at.elapsed() < FAILURE_LOG_INTERVAL) {
            return;
        }
        *logged_at = Some(Instant::now());
        tracing::warn!(%error, "FailedSignInAuditLog: could not record a failed sign-in");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::RecordingAuditEmitter;

    fn origin() -> RequestOrigin {
        RequestOrigin {
            ip_address: Some("203.0.113.9".to_string()),
            location: None,
            device: Some("Firefox 133 on Linux".to_string()),
        }
    }

    #[tokio::test]
    async fn attempts_past_the_bound_are_counted_into_the_next_entry() {
        let recorder = Arc::new(RecordingAuditEmitter::default());
        let failed = FailedSignIns::new(recorder.clone(), Arc::new(LocalCacheBackend::new(10)));
        let user = Uuid::new_v4();
        let start = Utc::now();
        for attempt in 0..12 {
            let at = start + chrono::Duration::seconds(attempt);
            let sign_in = AttemptedSignIn::by(SignInMethod::Password);
            failed
                .record_now(
                    user,
                    SignInFailureReason::WrongPassword,
                    sign_in,
                    origin(),
                    at,
                )
                .await;
        }
        let recorded = recorder.sign_in_failures();
        assert_eq!(recorded.len(), 10);
        assert!(recorded.iter().all(|event| event.failed_attempts == 1
            && event.first_failed_at.is_none()
            && event.sign_in_method.as_deref() == Some("Password")
            && event.ip_address.as_deref() == Some("203.0.113.9")));
        // The next window: its first entry stands for the two counted past the bound.
        let later = start + chrono::Duration::hours(2);
        let sign_in = AttemptedSignIn::through(SignInMethod::Saml, Some(" Okta "), None);
        failed
            .record_now(
                user,
                SignInFailureReason::AccountBlocked,
                sign_in,
                origin(),
                later,
            )
            .await;
        let recorded = recorder.sign_in_failures();
        let last = recorded.last().cloned();
        assert_eq!(recorded.len(), 11);
        assert_eq!(last.as_ref().map(|event| event.failed_attempts), Some(3));
        assert_eq!(
            last.as_ref().and_then(|event| event.first_failed_at),
            DateTime::from_timestamp_millis(
                (start + chrono::Duration::seconds(10)).timestamp_millis()
            )
        );
        assert_eq!(
            last.and_then(|event| event.sso_provider),
            Some("Okta".to_string())
        );
    }

    #[derive(Debug)]
    struct Unreachable;

    #[async_trait::async_trait]
    impl AtomicCacheBackend for Unreachable {
        async fn set_if_absent(
            &self,
            _: &str,
            _: String,
            _: Duration,
        ) -> Result<bool, ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("unreachable".to_string()))
        }

        async fn take(&self, _: &str) -> Result<Option<String>, ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("unreachable".to_string()))
        }

        async fn delete_if_value(&self, _: &str, _: &str) -> Result<bool, ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("unreachable".to_string()))
        }
    }

    #[tokio::test]
    async fn with_the_cache_unreachable_nothing_is_recorded() {
        let recorder = Arc::new(RecordingAuditEmitter::default());
        let failed = FailedSignIns::new(recorder.clone(), Arc::new(Unreachable));
        for _ in 0..2 {
            let sign_in = AttemptedSignIn::by(SignInMethod::Password);
            failed
                .record_now(
                    Uuid::new_v4(),
                    SignInFailureReason::WrongPassword,
                    sign_in,
                    origin(),
                    Utc::now(),
                )
                .await;
        }
        assert!(recorder.sign_in_failures().is_empty());
        // An id that is no account's is never counted.
        failed.record(
            &AfterAnswer::default(),
            "not-an-id",
            SignInFailureReason::WrongPassword,
            AttemptedSignIn::by(SignInMethod::Password),
            &origin(),
        );
        assert_eq!(
            failed_sign_in_key(Uuid::nil()),
            "audit-log:failed-sign-ins:{00000000-0000-0000-0000-000000000000}"
        );
    }
}
