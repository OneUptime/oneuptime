//! What the last check of a customer's AWS role found (Node's `AwsRoleCheckCache`): whether its
//! trust policy asks for the project's external id, or lets any in. It is kept for every
//! OneUptime server, in the cache they share: a role is checked once for all of them, and what a
//! test of a connection finds decides for every read at once.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::Utc;
use ou_cache::CacheBackend;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// Where the checks are in the shared cache (`ROLE_CHECK_CACHE_NAMESPACE`).
const NAMESPACE: &str = "cloud-aws-role-check";
/// A pass holds a day, a refusal an hour.
const PASS_MS: i64 = 24 * 60 * 60 * 1000;
const REFUSAL_MS: i64 = 60 * 60 * 1000;
/// A bound: there is one check for each connection, and connections are few.
const MOST_OWN_CHECKS: usize = 10_000;

/// What a check of a role found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AwsRoleCheckVerdict {
    /// The role is signed in to only with the project's own external id.
    #[serde(rename = "requires-external-id")]
    RequiresExternalId,
    /// The role is signed in to with any id: it is not used.
    #[serde(rename = "takes-any-external-id")]
    TakesAnyExternalId,
}

impl AwsRoleCheckVerdict {
    fn holds_for_ms(self) -> i64 {
        match self {
            Self::RequiresExternalId => PASS_MS,
            Self::TakesAnyExternalId => REFUSAL_MS,
        }
    }
}

/// A check as it is kept: what it found, and when the role was checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeptRoleCheck {
    verdict: AwsRoleCheckVerdict,
    checked_at_ms: i64,
}

impl KeptRoleCheck {
    /// Whether it holds at `now_ms`. A clock that went back lets no check hold for longer.
    fn holds_at(&self, now_ms: i64) -> bool {
        let age_ms = now_ms.saturating_sub(self.checked_at_ms);
        self.checked_at_ms > 0 && (0..self.verdict.holds_for_ms()).contains(&age_ms)
    }

    /// The check that the shared cache gave back, when it is one and holds at `now_ms`.
    fn read(text: &str, now_ms: i64) -> Option<Self> {
        let check: Self = serde_json::from_str(text).ok()?;
        check.holds_at(now_ms).then_some(check)
    }
}

fn shared_key(key: &str) -> String {
    format!("{NAMESPACE}-{key}")
}

/// The last check of each role, by a key that names the project, the connection and the role: no
/// project's check stands for another's.
#[derive(Clone, Default)]
pub struct AwsRoleChecks {
    /// What this server found itself: what it goes by while the shared cache is away.
    own: Arc<Mutex<HashMap<String, KeptRoleCheck>>>,
    shared: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for AwsRoleChecks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsRoleChecks")
            .field("is_shared", &self.shared.is_some())
            .finish_non_exhaustive()
    }
}

impl AwsRoleChecks {
    /// The checks of this server. Every part of it that asks for them goes by the same ones.
    pub fn of_this_server() -> Self {
        static THIS_SERVER: LazyLock<AwsRoleChecks> = LazyLock::new(AwsRoleChecks::default);
        THIS_SERVER.clone()
    }

    /// The same, kept for every server in `cache`.
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.shared = Some(cache);
        self
    }

    /// What the last check of the role `key` found, while it holds: whichever server made it, or
    /// this one while the shared cache is away. A refusal that this server found stands until a
    /// later check has passed.
    pub async fn verdict(&self, key: &str) -> Option<AwsRoleCheckVerdict> {
        self.verdict_at(key, Utc::now().timestamp_millis()).await
    }

    async fn verdict_at(&self, key: &str, now_ms: i64) -> Option<AwsRoleCheckVerdict> {
        let own = self.own_check(key, now_ms);
        let Some(cache) = &self.shared else {
            return own.map(|check| check.verdict);
        };
        let shared = match cache.get(&shared_key(key)).await {
            Ok(text) => text.and_then(|text| KeptRoleCheck::read(&text, now_ms)),
            Err(error) => {
                tracing::debug!(
                    key,
                    %error,
                    "AWS role check: the shared cache is away, this server goes by its own last check"
                );
                return own.map(|check| check.verdict);
            }
        };
        let own_refusal = own.filter(|own| {
            own.verdict == AwsRoleCheckVerdict::TakesAnyExternalId
                && shared.is_none_or(|shared| shared.checked_at_ms <= own.checked_at_ms)
        });
        own_refusal.or(shared).map(|check| check.verdict)
    }

    /// Keeps what a check of the role `key` found, begun at `checked_at_ms`, for as long as it
    /// holds from then.
    pub async fn keep(&self, key: &str, verdict: AwsRoleCheckVerdict, checked_at_ms: i64) {
        let check = KeptRoleCheck {
            verdict,
            checked_at_ms,
        };
        {
            let mut own = self.own.lock();
            if own.len() > MOST_OWN_CHECKS && !own.contains_key(key) {
                own.clear();
            }
            own.insert(key.to_owned(), check);
        }
        let Some(cache) = &self.shared else {
            return;
        };
        let holds_for_ms = verdict.holds_for_ms();
        let age_ms = Utc::now().timestamp_millis().saturating_sub(checked_at_ms);
        let left_ms = holds_for_ms.saturating_sub(age_ms).min(holds_for_ms);
        let seconds = u64::try_from(left_ms.saturating_add(999) / 1000).unwrap_or(0);
        let kept = match serde_json::to_string(&check) {
            Ok(text) => {
                let ttl = Duration::from_secs(seconds.max(1));
                cache.set(&shared_key(key), text, ttl).await
            }
            Err(error) => {
                tracing::error!(key, %error, "AWS role check: it could not be written as text");
                return;
            }
        };
        if let Err(error) = kept {
            tracing::debug!(
                key,
                %error,
                "AWS role check: the shared cache is away, this server alone knows the check"
            );
        }
    }

    /// Forgets what this server found itself (tests).
    pub(crate) fn forget_own(&self) {
        self.own.lock().clear();
    }

    fn own_check(&self, key: &str, now_ms: i64) -> Option<KeptRoleCheck> {
        let mut own = self.own.lock();
        let check = *own.get(key)?;
        if check.holds_at(now_ms) {
            return Some(check);
        }
        own.remove(key);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::AwsRoleCheckVerdict::{RequiresExternalId, TakesAnyExternalId};
    use super::*;
    use async_trait::async_trait;
    use ou_cache::{CacheError, LocalCacheBackend};
    use std::sync::atomic::{AtomicBool, Ordering};

    const KEY: &str = "project|connection|arn:aws:iam::123456789012:role/OneUptimeReadOnly";
    const MINUTE_MS: i64 = 60 * 1000;

    /// The cache that the servers share, which can be away.
    struct SharedCache {
        kept: LocalCacheBackend,
        is_away: AtomicBool,
    }

    impl SharedCache {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                kept: LocalCacheBackend::new(100),
                is_away: AtomicBool::new(false),
            })
        }

        fn answers(&self) -> Result<(), CacheError> {
            if self.is_away.load(Ordering::SeqCst) {
                return Err(CacheError::Away("it does not answer".to_string()));
            }
            Ok(())
        }
    }

    #[async_trait]
    impl CacheBackend for SharedCache {
        async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
            self.answers()?;
            self.kept.get(key).await
        }

        async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
            self.answers()?;
            self.kept.set(key, value, ttl).await
        }

        async fn delete(&self, key: &str) -> Result<(), CacheError> {
            self.answers()?;
            self.kept.delete(key).await
        }
    }

    /// One more server on `cache`, which has checked nothing itself.
    fn a_server(cache: &Arc<SharedCache>) -> AwsRoleChecks {
        AwsRoleChecks::default().with_cache(Arc::clone(cache) as Arc<dyn CacheBackend>)
    }

    #[tokio::test]
    async fn what_one_server_found_every_server_goes_by() {
        let cache = SharedCache::new();
        let (first, second) = (a_server(&cache), a_server(&cache));
        let now = Utc::now().timestamp_millis();
        assert_eq!(first.verdict(KEY).await, None);

        first.keep(KEY, RequiresExternalId, now).await;
        assert_eq!(second.verdict(KEY).await, Some(RequiresExternalId));
        assert_eq!(second.verdict("another role").await, None);

        // Whichever server checked last decides, for the one that found otherwise too.
        second.keep(KEY, TakesAnyExternalId, now + 1).await;
        assert_eq!(
            first.verdict_at(KEY, now + 1).await,
            Some(TakesAnyExternalId)
        );
        first.keep(KEY, RequiresExternalId, now + 2).await;
        assert_eq!(
            second.verdict_at(KEY, now + 2).await,
            Some(RequiresExternalId)
        );
    }

    #[tokio::test]
    async fn a_pass_holds_a_day_and_a_refusal_an_hour_from_the_check() {
        let cache = SharedCache::new();
        let (first, second) = (a_server(&cache), a_server(&cache));
        let now = Utc::now().timestamp_millis();
        for (verdict, minutes) in [(RequiresExternalId, 24 * 60), (TakesAnyExternalId, 60)] {
            first.keep(KEY, verdict, now).await;
            let end = now + minutes * MINUTE_MS;
            for server in [&first, &second] {
                assert_eq!(server.verdict_at(KEY, end - 1).await, Some(verdict));
                assert_eq!(server.verdict_at(KEY, end).await, None);
                // Nor does it hold before it was made: a clock that went back.
                assert_eq!(server.verdict_at(KEY, now - MINUTE_MS).await, None);
                first.keep(KEY, verdict, now).await;
            }
        }
    }

    #[tokio::test]
    async fn while_the_shared_cache_is_away_a_server_goes_by_its_own_last_check() {
        let cache = SharedCache::new();
        let (first, second) = (a_server(&cache), a_server(&cache));
        let now = Utc::now().timestamp_millis();
        first.keep(KEY, RequiresExternalId, now).await;
        assert_eq!(second.verdict(KEY).await, Some(RequiresExternalId));

        // A pass that a server only read is not its own.
        cache.is_away.store(true, Ordering::SeqCst);
        assert_eq!(first.verdict(KEY).await, Some(RequiresExternalId));
        assert_eq!(second.verdict(KEY).await, None);

        // A refusal that did not reach the cache stands for the server that found it, over the
        // older pass there, until a later check passes.
        second.keep(KEY, TakesAnyExternalId, now + 1).await;
        cache.is_away.store(false, Ordering::SeqCst);
        assert_eq!(
            second.verdict_at(KEY, now + 1).await,
            Some(TakesAnyExternalId)
        );
        assert_eq!(
            first.verdict_at(KEY, now + 1).await,
            Some(RequiresExternalId)
        );
        first.keep(KEY, RequiresExternalId, now + 2).await;
        assert_eq!(
            second.verdict_at(KEY, now + 2).await,
            Some(RequiresExternalId)
        );
    }

    #[tokio::test]
    async fn what_is_not_a_check_of_a_role_is_none() -> Result<(), CacheError> {
        let cache = SharedCache::new();
        let server = a_server(&cache);
        let now = Utc::now().timestamp_millis();
        let pass =
            |time: String| format!(r#"{{"verdict":"requires-external-id","checkedAtMs":{time}}}"#);
        for text in [
            String::new(),
            "requires-external-id".to_string(),
            r#"{"verdict":"requires-external-id","checkedAt"#.to_string(),
            r#"["requires-external-id"]"#.to_string(),
            r#""requires-external-id""#.to_string(),
            "null".to_string(),
            "42".to_string(),
            r#"{"verdict":"requires-external-id"}"#.to_string(),
            pass(format!("\"{now}\"")),
            pass(format!("{now}.5")),
            pass("-5".to_string()),
            pass((now + 60 * MINUTE_MS).to_string()),
            pass((now - 24 * 60 * MINUTE_MS).to_string()),
            format!(r#"{{"verdict":"REQUIRES-EXTERNAL-ID","checkedAtMs":{now}}}"#),
            format!(r#"{{"verdict":"pass","checkedAtMs":{now}}}"#),
        ] {
            let day = Duration::from_secs(24 * 60 * 60);
            cache.set(&shared_key(KEY), text.clone(), day).await?;
            assert_eq!(server.verdict(KEY).await, None, "{text}");
        }
        // What Node wrote is read.
        cache
            .set(
                &shared_key(KEY),
                pass(now.to_string()),
                Duration::from_secs(60),
            )
            .await?;
        assert_eq!(server.verdict(KEY).await, Some(RequiresExternalId));
        Ok(())
    }

    #[tokio::test]
    async fn the_parts_of_one_server_go_by_the_same_checks() {
        let now = Utc::now().timestamp_millis();
        let key = "the parts of one server";
        AwsRoleChecks::of_this_server()
            .keep(key, TakesAnyExternalId, now)
            .await;
        assert_eq!(
            AwsRoleChecks::of_this_server().verdict(key).await,
            Some(TakesAnyExternalId)
        );
        assert_eq!(AwsRoleChecks::default().verdict(key).await, None);
    }
}
