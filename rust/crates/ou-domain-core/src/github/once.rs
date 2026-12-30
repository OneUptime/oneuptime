//! An event of a code host is handled once, however often it is sent.

use crate::state::CoreDomainState;
use crate::DomainError;
use std::future::Future;
use std::time::Duration;

/// How long an event has to be handled before the same one is handled when it is sent again: its
/// server stopped on the way then.
const TIME_TO_HANDLE: Duration = Duration::from_secs(5 * 60);
/// How long an event that was handled is remembered (Node's `DELIVERY_DEDUPE_SECONDS`).
const REMEMBERED: Duration = Duration::from_secs(6 * 60 * 60);
/// What the shared cache says of an event while it is handled.
const BEING_HANDLED: &str = "handling";
/// What it says once the event is handled.
const HANDLED: &str = "1";

/// Handles the event `id` with `handle`, unless it is handled already or is being handled: `None`
/// then. One that failed is handled when it is sent again. An event without an id always is, and
/// so is one while the cache does not answer.
pub(super) async fn once<T>(
    state: &CoreDomainState,
    prefix: &str,
    id: Option<&str>,
    handle: impl Future<Output = Result<T, DomainError>>,
) -> Result<Option<T>, DomainError> {
    let Some((id, cache)) = id.zip(state.atomic_cache.as_ref()) else {
        return handle.await.map(Some);
    };
    let key = format!("{prefix}{id}");
    let begun = cache
        .set_if_absent(&key, BEING_HANDLED.to_owned(), TIME_TO_HANDLE)
        .await;
    if matches!(begun, Ok(false)) {
        return Ok(None);
    }
    let handled = handle.await;
    let noted = if handled.is_ok() {
        cache
            .set_if_changed(&key, HANDLED.to_owned(), REMEMBERED)
            .await
    } else {
        cache.delete_if_value(&key, BEING_HANDLED).await
    };
    if let Err(error) = noted {
        tracing::warn!(event = %key, %error, "It could not be noted what became of a code host's event");
    }
    handled.map(Some)
}

/// What a code host is answered for an event that failed. No host sends one again by itself: it
/// shows the event as failed, with these words, and sends it again when a person asks it to.
pub(super) fn failed_just_now() -> DomainError {
    DomainError::ServiceUnavailable(
        "OneUptime could not handle this event just now. Send it again in a few minutes."
            .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::{
        handle_interactive_webhook_event, CodeWebhookHandler, GitHubWebhookHandlingResult,
        VerifiedCodeHostDelivery,
    };
    use super::*;
    use crate::state::{CoreDomainConfig, InMemoryCoreStore};
    use async_trait::async_trait;
    use ou_base_api::InMemoryAuthResolver;
    use ou_cache::{AtomicCacheBackend, CacheError};
    use parking_lot::Mutex;
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::time::timeout;

    const MINUTE: Duration = Duration::from_secs(60);

    /// A shared cache whose clock the test moves: by key, what it holds and for how long.
    #[derive(Default)]
    struct Shared(Mutex<HashMap<String, (String, Duration)>>);

    impl Shared {
        fn later(&self, by: Duration) {
            self.0.lock().retain(|_, (_, left)| {
                *left = left.saturating_sub(by);
                !left.is_zero()
            });
        }
    }

    #[async_trait]
    impl AtomicCacheBackend for Shared {
        async fn set_if_absent(
            &self,
            key: &str,
            value: String,
            ttl: Duration,
        ) -> Result<bool, CacheError> {
            let mut held = self.0.lock();
            let is_absent = !held.contains_key(key);
            if is_absent {
                held.insert(key.to_owned(), (value, ttl));
            }
            Ok(is_absent)
        }

        async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
            Ok(self.0.lock().remove(key).map(|(value, _)| value))
        }

        async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
            let mut held = self.0.lock();
            let is_it = held.get(key).is_some_and(|(value, _)| value == expected);
            if is_it {
                held.remove(key);
            }
            Ok(is_it)
        }

        async fn set_if_changed(
            &self,
            key: &str,
            value: String,
            ttl: Duration,
        ) -> Result<bool, CacheError> {
            let mut held = self.0.lock();
            let is_new = held.get(key).is_none_or(|(before, _)| *before != value);
            if is_new {
                held.insert(key.to_owned(), (value, ttl));
            }
            Ok(is_new)
        }
    }

    /// Code, which never gets through its first event and fails with its second.
    #[derive(Default)]
    struct Code {
        asked: AtomicUsize,
    }

    #[async_trait]
    impl CodeWebhookHandler for Code {
        async fn github_app_slug(&self) -> Option<String> {
            None
        }

        async fn handle_github_event(
            &self,
            _event: &str,
            _delivery_id: Option<&str>,
            _payload: &Value,
        ) -> Result<GitHubWebhookHandlingResult, DomainError> {
            match self.asked.fetch_add(1, Ordering::SeqCst) {
                0 => std::future::pending().await,
                1 => Err(DomainError::Internal("GitHub does not answer".to_owned())),
                _ => Ok(GitHubWebhookHandlingResult::handled("replied", None)),
            }
        }

        async fn handle_code_host_event(
            &self,
            delivery: VerifiedCodeHostDelivery<'_>,
        ) -> Result<GitHubWebhookHandlingResult, DomainError> {
            self.handle_github_event(delivery.event, delivery.delivery_id, delivery.payload)
                .await
        }
    }

    #[tokio::test]
    async fn an_event_is_handled_again_unless_it_was_handled_to_its_end(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cache = Arc::new(Shared::default());
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::new(InMemoryAuthResolver::new("a-test-secret")),
            Arc::new(InMemoryCoreStore::new()),
        );
        state.atomic_cache = Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>);
        state.code_webhooks = Some(Arc::new(Code::default()));
        let comment = json!({ "action": "created" });
        let sent = || async {
            match handle_interactive_webhook_event(&state, "issue_comment", Some("d1"), &comment)
                .await
            {
                Ok(handled) => handled.outcome,
                Err(error) => error.status_code().to_string(),
            }
        };

        // Its server stops while it handles the event. Until its time is over it may still be at it.
        let cut_off = timeout(Duration::from_millis(20), sent()).await;
        assert!(cut_off.is_err(), "{cut_off:?}");
        assert_eq!(sent().await, "duplicate-delivery");
        cache.later(5 * MINUTE);
        // One that failed is told as failed, and handled as soon as it is sent again.
        assert_eq!(sent().await, "503 Service Unavailable");
        assert_eq!(sent().await, "replied");
        // One that was handled is not, for hours.
        for hours in [0, 1, 4] {
            cache.later(hours * 60 * MINUTE);
            assert_eq!(sent().await, "duplicate-delivery", "{hours} hours later");
        }
        Ok(())
    }
}
