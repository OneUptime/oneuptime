//! What a call is to say, kept while it rings: some providers ask for it only when somebody
//! answers, and may ask any server of the installation, one of the last version among them.

use std::sync::LazyLock;
use std::time::Duration;

use ou_cache::{CacheBackend, LocalCacheBackend};

/// The calls this process placed, for an installation without a cache its servers share.
static PLACED_HERE: LazyLock<LocalCacheBackend> = LazyLock::new(|| LocalCacheBackend::new(10_000));

/// The calls through one provider.
pub(super) struct KeptCalls {
    /// What Node's servers keep them under.
    pub(super) namespace: &'static str,
    pub(super) kept_for: Duration,
}

impl KeptCalls {
    fn key(&self, call_log_id: &str) -> String {
        format!("{}-{call_log_id}", self.namespace)
    }

    /// Keeps what the call of the log `call_log_id` is to say.
    pub(super) async fn keep(
        &self,
        call_log_id: &str,
        words: String,
        shared: Option<&dyn CacheBackend>,
    ) {
        let key = self.key(call_log_id);
        let kept = match shared {
            Some(shared) => shared.set(&key, words.clone(), self.kept_for).await,
            None => Ok(()),
        };
        if let Err(error) = kept.and(PLACED_HERE.set(&key, words, self.kept_for).await) {
            tracing::warn!(%error, call_log_id, "What a call is to say could not be kept: another server that is asked for it does not know it");
        }
    }

    /// What was kept for the call of the log `call_log_id`, while it is known.
    pub(super) async fn of_log(
        &self,
        call_log_id: &str,
        shared: Option<&dyn CacheBackend>,
    ) -> Option<String> {
        let key = self.key(call_log_id);
        let anywhere = match shared {
            Some(shared) => shared.get("nothing").await.unwrap_or_else(|error| {
                tracing::warn!(%error, call_log_id, "What a call is to say could not be read");
                None
            }),
            None => None,
        };
        match anywhere {
            Some(words) => Some(words),
            None => PLACED_HERE.get(&key).await.ok().flatten(),
        }
    }
}
