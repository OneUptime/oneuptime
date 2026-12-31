//! A provider that got no answer in time, or an error, sends the same webhook again: what a
//! delivery asks for is done for the first one only.

use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, Instant};

use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_crypto::sha256_hex;
use ou_db_pg::workspace_messaging::WorkspaceType;
use parking_lot::Mutex;
use serde_json::json;

use crate::connect_requests::WORKSPACE_CONNECT_REQUEST_TTL_SECS;

/// The most deliveries one server remembers itself.
const MOST_REMEMBERED: usize = 10_000;

/// How long Valkey may take to say whether another server took a delivery.
const VALKEY_ANSWERS_WITHIN: Duration = Duration::from_secs(2);

/// The deliveries this server took, by key, each with when it may be forgotten.
#[derive(Debug, Default)]
pub struct SeenDeliveries {
    taken: Mutex<HashMap<String, Instant>>,
}

impl SeenDeliveries {
    /// Whether this is the first delivery under `key`, which it is no more for `kept_for`. The
    /// servers of one OneUptime tell each other through Valkey; without it, or while it does not
    /// answer, each goes by what it took itself.
    pub(super) async fn is_first(
        &self,
        cache: Option<&dyn CacheBackend>,
        key: &str,
        kept_for: Duration,
    ) -> bool {
        let is_first_here = self.take(key, kept_for);
        let Some(valkey) = cache.and_then(CacheBackend::as_valkey) else {
            return is_first_here;
        };
        // Asked for one taken here too: Valkey may have been away when it was.
        let asked = valkey.set_if_absent(key, "1".to_owned(), kept_for);
        let is_first_anywhere = match tokio::time::timeout(VALKEY_ANSWERS_WITHIN, asked).await {
            Ok(Ok(is_first)) => is_first,
            Ok(Err(error)) => {
                tracing::warn!(%error, "Valkey could not say whether a webhook came before: another server may have taken it");
                true
            }
            Err(_) => {
                tracing::warn!("Valkey did not say in time whether a webhook came before: another server may have taken it");
                true
            }
        };
        is_first_here && is_first_anywhere
    }

    /// Whether nothing else came under `key` before: this is the first delivery, or `content` is
    /// what the first one had, which its sender may send again.
    pub(super) async fn is_first_or_same(
        &self,
        cache: Option<&dyn CacheBackend>,
        key: &str,
        content: &str,
        kept_for: Duration,
    ) -> bool {
        let of_content = format!("{key}:{content}");
        if self.take(key, kept_for) {
            self.take(&of_content, kept_for);
        } else if !self.is_taken(&of_content) {
            return false;
        }
        let Some(valkey) = cache.and_then(CacheBackend::as_valkey) else {
            return true;
        };
        let asked = async {
            if valkey
                .set_if_absent(key, content.to_owned(), kept_for)
                .await?
            {
                return Ok(true);
            }
            let first = valkey.get(key).await?;
            Ok::<_, ou_cache::CacheError>(first.is_none_or(|first| first == content))
        };
        match tokio::time::timeout(VALKEY_ANSWERS_WITHIN, asked).await {
            Ok(Ok(is_ours)) => is_ours,
            Ok(Err(_)) | Err(_) => {
                tracing::warn!(
                    "Valkey could not say whether a webhook came before: another server may have taken it"
                );
                true
            }
        }
    }

    fn is_taken(&self, key: &str) -> bool {
        let now = Instant::now();
        let taken = self.taken.lock();
        taken
            .get(key)
            .is_some_and(|forgotten_at| now < *forgotten_at)
    }

    /// Lets the next delivery under `key` be a first one again: what this one asked for was not
    /// done.
    pub(super) async fn forget(&self, cache: Option<&dyn CacheBackend>, key: &str) {
        self.taken.lock().remove(key);
        let Some(valkey) = cache.and_then(CacheBackend::as_valkey) else {
            return;
        };
        let asked = tokio::time::timeout(VALKEY_ANSWERS_WITHIN, valkey.delete(key));
        if !matches!(asked.await, Ok(Ok(()))) {
            tracing::warn!(
                "Valkey did not forget a delivery: it counts as taken until its time is over"
            );
        }
    }

    /// Asks somebody to connect their chat account, once in a conversation while the button they
    /// were given works: whoever writes one message after another is asked under the first.
    /// `asking` tells whether they were asked; if not, the next message asks them.
    pub(super) async fn ask_to_connect_once(
        &self,
        cache: Option<&dyn CacheBackend>,
        (workspace, workspace_id): (WorkspaceType, &str),
        conversation: &str,
        chat_user_id: &str,
        asking: impl Future<Output = bool>,
    ) {
        // Node's key of the same (`WorkspaceConnectPromptOnce`).
        let person = json!([workspace.as_str(), workspace_id, conversation, chat_user_id]);
        let person = sha256_hex(person.to_string().as_bytes());
        let key = format!("workspace-connect-prompt-{person}");
        let works_for = Duration::from_secs(WORKSPACE_CONNECT_REQUEST_TTL_SECS);
        if self.is_first(cache, &key, works_for).await && !asking.await {
            self.forget(cache, &key).await;
        }
    }

    fn take(&self, key: &str, kept_for: Duration) -> bool {
        let now = Instant::now();
        let mut taken = self.taken.lock();
        if taken
            .get(key)
            .is_some_and(|forgotten_at| now < *forgotten_at)
        {
            return false;
        }
        if taken.len() >= MOST_REMEMBERED {
            taken.retain(|_, forgotten_at| now < *forgotten_at);
        }
        if taken.len() >= MOST_REMEMBERED {
            // Still full: the older half goes.
            let mut ends: Vec<Instant> = taken.values().copied().collect();
            let half = ends.len() / 2;
            let (_, middle, _) = ends.select_nth_unstable(half);
            let middle = *middle;
            taken.retain(|_, forgotten_at| middle < *forgotten_at);
        }
        taken.insert(key.to_owned(), now + kept_for);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_delivery_is_taken_once_until_it_is_forgotten() {
        let seen = SeenDeliveries::default();
        let minute = Duration::from_secs(60);
        assert!(seen.is_first(None, "a", minute).await);
        assert!(!seen.is_first(None, "a", minute).await);
        assert!(seen.is_first(None, "b", minute).await);
        seen.forget(None, "a").await;
        assert!(seen.is_first(None, "a", minute).await);
        assert!(!seen.is_first(None, "b", minute).await);

        assert!(seen.is_first(None, "short", Duration::ZERO).await);
        assert!(seen.is_first(None, "short", minute).await);
        assert!(!seen.is_first(None, "short", minute).await);

        seen.forget(None, "b").await;
        assert!(seen.is_first(None, "b", minute).await);
        assert!(!seen.is_first(None, "a", minute).await);
    }

    #[tokio::test]
    async fn a_delivery_may_come_again_as_it_was_and_not_with_other_content() {
        let seen = SeenDeliveries::default();
        let minute = Duration::from_secs(60);
        for (content, is_taken) in [("a", true), ("b", false), ("a", true), ("b", false)] {
            assert_eq!(
                seen.is_first_or_same(None, "key", content, minute).await,
                is_taken,
                "{content}"
            );
        }
    }

    #[tokio::test]
    async fn somebody_is_asked_to_connect_once_in_a_conversation() {
        let seen = SeenDeliveries::default();
        let asked = Mutex::new(Vec::new());
        let ask = |conversation: &'static str, person: &'static str, is_told: bool| {
            let (seen, asked) = (&seen, &asked);
            async move {
                let slack = (WorkspaceType::Slack, "T0ACME");
                let asking = async {
                    asked.lock().push((conversation, person, is_told));
                    is_told
                };
                seen.ask_to_connect_once(None, slack, conversation, person, asking)
                    .await;
            }
        };
        // What did not reach them does not count.
        ask("C0OPS:1.2", "U0ADA", false).await;
        ask("C0OPS:1.2", "U0ADA", true).await;
        ask("C0OPS:1.2", "U0ADA", true).await;
        ask("C0OPS:1.2", "U0BOB", true).await;
        ask("C0OPS:1.3", "U0ADA", true).await;
        assert_eq!(
            *asked.lock(),
            [
                ("C0OPS:1.2", "U0ADA", false),
                ("C0OPS:1.2", "U0ADA", true),
                ("C0OPS:1.2", "U0BOB", true),
                ("C0OPS:1.3", "U0ADA", true),
            ]
        );
    }

    #[tokio::test]
    async fn the_oldest_are_forgotten_when_too_many_came() {
        let seen = SeenDeliveries::default();
        let minute = Duration::from_secs(60);
        for number in 0..MOST_REMEMBERED {
            assert!(seen.is_first(None, &number.to_string(), minute).await);
        }
        assert!(seen.is_first(None, "one more", minute).await);
        assert!(seen.taken.lock().len() <= MOST_REMEMBERED / 2 + 1);
        assert!(!seen.is_first(None, "one more", minute).await);
        assert!(
            !seen
                .is_first(None, &(MOST_REMEMBERED - 1).to_string(), minute)
                .await
        );
        assert!(seen.is_first(None, "0", minute).await);
    }
}
