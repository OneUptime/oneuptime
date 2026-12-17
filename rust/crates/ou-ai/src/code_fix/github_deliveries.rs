//! Whether GitHub's pull request and check suite webhooks reach this server, by installation
//! of the App (Node's `GitHubPullRequestDeliveries` and `GitHubCheckSuiteDeliveries`).
//!
//! The webhooks say when a pull request is merged, closed, gets new commits, or its CI
//! finishes, so where they arrive the sweep ([`super::pull_request_sync`]) reads an open pull
//! request on GitHub once a day, for the deliveries that never come. They do not arrive from
//! an App not subscribed to them, nor on a server GitHub has no route to: a delivery from an
//! installation is remembered for 30 days, and the pull requests of an installation none came
//! from are read on every run. Without the cache, none is remembered: every run.

use std::sync::Arc;
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use ou_cache::CacheBackend;

/// The key prefix a pull request delivery is remembered under, then the installation.
const PULL_REQUEST_DELIVERIES_PREFIX: &str = "github-pull-request-deliveries-";

/// The key prefix a completed check suite's delivery is remembered under.
const CHECK_SUITE_DELIVERIES_PREFIX: &str = "github-check-suite-deliveries-";

/// How long one is remembered (`PULL_REQUEST_DELIVERIES_REMEMBERED_DAYS`): long, so a pull
/// request left open in a quiet repository is not read every run again for want of others.
const REMEMBERED_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The webhooks remembered, in the cache every replica reads.
#[derive(Clone)]
pub struct GitHubDeliveries {
    cache: Arc<dyn CacheBackend>,
}

impl std::fmt::Debug for GitHubDeliveries {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubDeliveries").finish_non_exhaustive()
    }
}

impl GitHubDeliveries {
    /// Remembered in `cache`.
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self { cache }
    }

    async fn mark(&self, prefix: &str, installation_id: &str) {
        let key = format!("{prefix}{installation_id}");
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        if let Err(error) = self.cache.set(&key, now, REMEMBERED_FOR).await {
            tracing::debug!(
                "Could not remember a delivery from GitHub App installation {installation_id}: {error}"
            );
        }
    }

    async fn has(&self, prefix: &str, installation_id: &str) -> bool {
        match self.cache.get(&format!("{prefix}{installation_id}")).await {
            Ok(value) => value.is_some_and(|value| !value.is_empty()),
            Err(error) => {
                tracing::debug!(
                    "Could not tell whether GitHub App installation {installation_id} delivers its events: {error}"
                );
                false
            }
        }
    }

    /// A pull request delivery came from `installation_id`, now.
    pub async fn mark_pull_request(&self, installation_id: &str) {
        self.mark(PULL_REQUEST_DELIVERIES_PREFIX, installation_id)
            .await;
    }

    /// Whether one came from it in the last 30 days.
    pub async fn has_pull_request(&self, installation_id: &str) -> bool {
        self.has(PULL_REQUEST_DELIVERIES_PREFIX, installation_id)
            .await
    }

    /// A completed check suite's delivery came from `installation_id`, now.
    pub async fn mark_check_suite(&self, installation_id: &str) {
        self.mark(CHECK_SUITE_DELIVERIES_PREFIX, installation_id)
            .await;
    }

    /// Whether one came from it in the last 30 days.
    pub async fn has_check_suite(&self, installation_id: &str) -> bool {
        self.has(CHECK_SUITE_DELIVERIES_PREFIX, installation_id)
            .await
    }
}
