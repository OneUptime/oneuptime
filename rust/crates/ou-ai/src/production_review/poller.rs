//! Finding the pull requests of GitLab, Forgejo and Gitea to review (Node's
//! `ProductionReviewPoller`).
//!
//! GitHub tells OneUptime of a pull request through the App's webhooks. A GitLab, Forgejo or
//! Gitea repository is connected with an access token and sends nothing, so OneUptime asks:
//! every minute, each such repository with Production Review on is read for its open pull
//! (merge) requests that changed since its last poll, and a review is asked for each whose head
//! is new, under the rules GitHub's trigger keeps, cheapest first: it is open and not a draft;
//! not OneUptime's own nor a bot's; its branch is in the repository itself; its head is not one
//! a review was already asked for; and its author can write to the repository, as the host
//! says now (Forgejo and Gitea say it only to the repository's administrators: with a token
//! whose account only writes, the branch rule is the rule).
//!
//! Where a repository's poll got to is kept in the cache. Each poll reads from a little before
//! it, and after an outage at most a day back; with no cache it starts a few minutes back.
//!
//! A minute that has no time for every repository is carried on by the next, from just after
//! the repository it began with last. So one that cannot be read keeps none waiting.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::CacheBackend;
use ou_code_host::hosts::types::CodeHostPullRequestDetails;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::host::{is_bot_login, AuthorWriteAccess, PolledReviewHost, ProductionReviewHosts};
use super::queue::{ProductionReviewQueue, ProductionReviewRequest, ReviewedHost};
use super::report::ProductionReviewTrigger;

/// A poll reads from this long before where the last one got to (`POLL_OVERLAP_SECONDS`).
pub const POLL_OVERLAP_SECONDS: i64 = 5 * 60;

/// The first poll of a repository, or one with no cache, starts this far back
/// (`POLL_FIRST_LOOKBACK_SECONDS`).
pub const POLL_FIRST_LOOKBACK_SECONDS: i64 = 15 * 60;

/// However long ago the last poll was, a poll reads at most this far back
/// (`POLL_MAX_LOOKBACK_SECONDS`).
pub const POLL_MAX_LOOKBACK_SECONDS: i64 = 24 * 60 * 60;

/// The repositories one tick polls (`POLLED_REPOSITORIES_PER_TICK`).
pub const POLLED_REPOSITORIES_PER_TICK: usize = 200;

/// Repositories polled at once (`POLL_CONCURRENCY`).
const POLL_CONCURRENCY: usize = 5;

/// A tick starts no more polls after this long (`POLL_TICK_BUDGET_MS`).
pub const POLL_TICK_BUDGET: StdDuration = StdDuration::from_secs(4 * 60);

/// A host's answer to whether an author may write, kept this long
/// (`AUTHOR_TRUST_CACHE_SECONDS`).
pub const AUTHOR_TRUST_CACHE_SECONDS: u64 = 10 * 60;

const CURSOR_NAMESPACE: &str = "production-review-poll";
const TRUST_NAMESPACE: &str = "production-review-author-trust";

/// Where the id of the repository a tick began with last is kept.
const LAST_REPOSITORY_KEY: &str = "production-review-poll-last-repository";

/// Why a pull request the poll read was, or was not, asked about
/// (`ProductionReviewPollOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductionReviewPollOutcome {
    Asked,
    NotOpen,
    Draft,
    OwnPullRequest,
    Bot,
    /// A fork's, or (Forgejo, Gitea) one whose head is no branch: AGit's.
    Fork,
    AlreadyAsked,
    AuthorCannotWrite,
}

/// How the cache keeps what a host said of an author (`AUTHOR_WRITE_ACCESS_KEPT`).
fn kept_access(access: AuthorWriteAccess) -> &'static str {
    match access {
        AuthorWriteAccess::CanWrite => "1",
        AuthorWriteAccess::CannotWrite => "0",
        AuthorWriteAccess::NotSaid => "?",
    }
}

fn read_kept_access(kept: &str) -> Option<AuthorWriteAccess> {
    [
        AuthorWriteAccess::CanWrite,
        AuthorWriteAccess::CannotWrite,
        AuthorWriteAccess::NotSaid,
    ]
    .into_iter()
    .find(|access| kept_access(*access) == kept)
}

/// What one tick polled (`ProductionReviewPollResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProductionReviewPollResult {
    pub repositories: usize,
    pub asked: usize,
}

/// A repository the poll reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolledRepository {
    pub id: Uuid,
    pub project_id: Uuid,
    pub provider: CodeRepositoryType,
    pub is_production_review_enabled: bool,
}

/// `getNextCursor`: where the next poll goes on from - now, or, when the host stopped at a page
/// short of the newest, the last pull request it listed (the overlap taken back). A page that
/// moved nothing on goes on from now, so a poll never reads the same page forever.
pub fn next_cursor(
    since: DateTime<Utc>,
    now: DateTime<Utc>,
    continue_from: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    match continue_from {
        Some(from) if from > since && from < now => from + Duration::seconds(POLL_OVERLAP_SECONDS),
        _ => now,
    }
}

/// The poll of GitLab's, Forgejo's and Gitea's repositories.
#[derive(Clone)]
pub struct ProductionReviewPoller {
    pool: PgPool,
    hosts: ProductionReviewHosts,
    queue: ProductionReviewQueue,
    cache: Arc<dyn CacheBackend>,
    products: Option<ServerProducts>,
}

impl std::fmt::Debug for ProductionReviewPoller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProductionReviewPoller")
            .finish_non_exhaustive()
    }
}

impl ProductionReviewPoller {
    pub fn new(
        pool: PgPool,
        hosts: ProductionReviewHosts,
        queue: ProductionReviewQueue,
        cache: Arc<dyn CacheBackend>,
    ) -> Self {
        Self {
            pool,
            hosts,
            queue,
            cache,
            products: None,
        }
    }

    /// Reads nothing of a Git server while the server has Code switched off.
    #[must_use]
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.products = Some(products);
        self
    }

    /// `pollAll`: every GitLab, Forgejo and Gitea repository with Production Review on, polled
    /// a few at a time, from where the last tick stopped. One repository that cannot be read
    /// does not stop the rest.
    pub async fn poll_all(&self) -> Result<ProductionReviewPollResult, sqlx::Error> {
        if let Some(products) = &self.products {
            if products.off_reason(ProductKey::Code).await.is_some() {
                return Ok(ProductionReviewPollResult::default());
            }
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "repositoryHostedAt", "isProductionReviewEnabled"
               FROM "CodeRepository"
               WHERE "repositoryHostedAt" IN ('GitLab', 'Forgejo')
                 AND "isProductionReviewEnabled" = true AND "deletedAt" IS NULL
               ORDER BY "_id" ASC"#,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut repositories: Vec<PolledRepository> = rows
            .iter()
            .filter_map(|row| {
                Some(PolledRepository {
                    id: row.try_get("_id").ok()?,
                    project_id: row.try_get("projectId").ok()?,
                    provider: CodeRepositoryType::read(
                        row.try_get::<Option<String>, _>("repositoryHostedAt")
                            .ok()
                            .flatten()
                            .as_deref(),
                    ),
                    is_production_review_enabled: row
                        .try_get::<Option<bool>, _>("isProductionReviewEnabled")
                        .ok()
                        .flatten()
                        == Some(true),
                })
            })
            .collect();
        if let Some(last) = self.last_repository().await {
            let next = repositories.partition_point(|repository| repository.id <= last);
            repositories.rotate_left(next);
        }
        let now = Utc::now();
        let started = std::time::Instant::now();
        let mut result = ProductionReviewPollResult::default();
        for batch in repositories.chunks(POLL_CONCURRENCY) {
            if result.repositories >= POLLED_REPOSITORIES_PER_TICK
                || started.elapsed() >= POLL_TICK_BUDGET
            {
                tracing::info!(
                    "AIAgent:FindPullRequestsToReviewInProduction: {} of {} repositories are left for the next minute",
                    repositories.len() - result.repositories,
                    repositories.len()
                );
                break;
            }
            // Before their polls, so that one which ends the worker is passed over by the next.
            if let Some(last) = batch.last() {
                self.keep_last_repository(last.id).await;
            }
            let counts = futures::future::join_all(batch.iter().map(|repository| async move {
                match self.poll_repository(repository, now).await {
                    Ok(asked) => asked,
                    Err(error) => {
                        tracing::info!(
                            repository_id = %repository.id,
                            "Production review poll of a repository failed; it is read again next minute: {error}"
                        );
                        0
                    }
                }
            }))
            .await;
            result.repositories += batch.len();
            result.asked += counts.into_iter().sum::<usize>();
        }
        Ok(result)
    }

    /// `pollRepository`: one repository - its open pull requests that changed since its last
    /// poll, and a review asked for each that needs one. How many were asked for. Fails when its
    /// host could not be read: the poll starts from the same place next time.
    pub async fn poll_repository(
        &self,
        repository: &PolledRepository,
        now: DateTime<Utc>,
    ) -> Result<usize, String> {
        if !repository.is_production_review_enabled {
            return Ok(0);
        }
        let Some(host) = self
            .hosts
            .open_polled(repository.id)
            .await
            .map_err(|error| error.to_string())?
        else {
            // Not connected now: its repository's pages say why.
            return Ok(0);
        };
        let since = self.read_start(repository.id, now).await;
        let updated = host
            .list_updated_pull_requests(since)
            .await
            .map_err(|error| error.to_string())?;
        let mut asked = 0;
        for pull_request in &updated.pull_requests {
            let outcome = self
                .consider(repository, &host, pull_request)
                .await
                .map_err(|error| error.to_string())?;
            if outcome == ProductionReviewPollOutcome::Asked {
                asked += 1;
            }
        }
        self.write_cursor(
            repository.id,
            next_cursor(since, now, updated.continue_from),
        )
        .await;
        Ok(asked)
    }

    /// `consider`: one pull request the poll read - a review asked for, or why not.
    pub async fn consider(
        &self,
        repository: &PolledRepository,
        host: &dyn PolledReviewHost,
        pull_request: &CodeHostPullRequestDetails,
    ) -> Result<ProductionReviewPollOutcome, sqlx::Error> {
        if !pull_request.is_open || pull_request.head_sha.is_empty() {
            return Ok(ProductionReviewPollOutcome::NotOpen);
        }
        if pull_request.is_draft {
            return Ok(ProductionReviewPollOutcome::Draft);
        }
        if host.is_own_pull_request(pull_request) {
            return Ok(ProductionReviewPollOutcome::OwnPullRequest);
        }
        if is_bot_login(Some(&pull_request.author_login)) {
            return Ok(ProductionReviewPollOutcome::Bot);
        }
        if pull_request.is_from_fork {
            return Ok(ProductionReviewPollOutcome::Fork);
        }
        let number = u64::try_from(pull_request.number).unwrap_or(0);
        let task = self
            .queue
            .find_task(
                repository.project_id,
                repository.id,
                number,
                host.provider(),
            )
            .await?;
        let asked_before = task.as_ref().and_then(|task| task.review());
        if asked_before.is_some_and(|review| review.head_sha() == pull_request.head_sha) {
            return Ok(ProductionReviewPollOutcome::AlreadyAsked);
        }
        // A host that will not say goes by the branch, checked above: only someone who can
        // write pushes a branch of the repository itself.
        if self
            .author_write_access(repository.id, host, pull_request)
            .await
            == AuthorWriteAccess::CannotWrite
        {
            return Ok(ProductionReviewPollOutcome::AuthorCannotWrite);
        }
        self.queue
            .request(&ProductionReviewRequest {
                project_id: repository.project_id,
                code_repository_id: repository.id,
                pull_request_number: number,
                pull_request_title: pull_request.title.clone(),
                head_sha: pull_request.head_sha.clone(),
                is_from_fork: false,
                trigger: ProductionReviewTrigger::PullRequestChanged,
                is_author_trusted: true,
                requested_by_login: Some(pull_request.author_login.clone())
                    .filter(|login| !login.is_empty()),
                requested_by_user_id: None,
                is_immediate: false,
                host: ReviewedHost::CodeHost {
                    provider: host.provider(),
                    pull_request_url: Some(pull_request.html_url.clone())
                        .filter(|url| !url.is_empty()),
                },
            })
            .await?;
        tracing::debug!(
            repository_id = %repository.id,
            number,
            head = %pull_request.head_sha,
            "Production review asked for"
        );
        Ok(ProductionReviewPollOutcome::Asked)
    }

    /// `getAuthorWriteAccess`: what a pull request's host says of whether its author may write -
    /// kept a few minutes. A cache that cannot be reached asks the host; a host that could not
    /// be read, or an author with no name, is `CannotWrite`: nothing is reviewed on a guess.
    pub async fn author_write_access(
        &self,
        repository_id: Uuid,
        host: &dyn PolledReviewHost,
        pull_request: &CodeHostPullRequestDetails,
    ) -> AuthorWriteAccess {
        let author = if pull_request.author_id.is_empty() {
            pull_request.author_login.to_lowercase()
        } else {
            pull_request.author_id.clone()
        };
        if author.is_empty() {
            return AuthorWriteAccess::CannotWrite;
        }
        let key = format!("{TRUST_NAMESPACE}-{repository_id}:{author}");
        match self.cache.get(&key).await {
            Ok(Some(kept)) => {
                if let Some(access) = read_kept_access(&kept) {
                    return access;
                }
            }
            Ok(None) => {}
            Err(error) => tracing::debug!("Production review poll: {error}"),
        }
        let access = match host.author_write_access(pull_request).await {
            Ok(access) => access,
            Err(error) => {
                tracing::debug!(
                    "Production review poll: could not read whether {} may write: {error}",
                    pull_request.author_login
                );
                return AuthorWriteAccess::CannotWrite;
            }
        };
        if let Err(error) = self
            .cache
            .set(
                &key,
                kept_access(access).to_string(),
                StdDuration::from_secs(AUTHOR_TRUST_CACHE_SECONDS),
            )
            .await
        {
            tracing::debug!("Production review poll: {error}");
        }
        access
    }

    /// `readStart`: where a repository's poll starts - a little before where its last one got
    /// to, at most a day back - or, the first time, a few minutes back.
    pub async fn read_start(&self, repository_id: Uuid, now: DateTime<Utc>) -> DateTime<Utc> {
        let earliest = now - Duration::seconds(POLL_MAX_LOOKBACK_SECONDS);
        let last = match self
            .cache
            .get(&format!("{CURSOR_NAMESPACE}-{repository_id}"))
            .await
        {
            Ok(Some(kept)) => DateTime::parse_from_rfc3339(&kept)
                .ok()
                .map(|at| at.with_timezone(&Utc)),
            Ok(None) => None,
            Err(error) => {
                tracing::debug!("Production review poll: {error}");
                None
            }
        };
        let Some(last) = last else {
            return now - Duration::seconds(POLL_FIRST_LOOKBACK_SECONDS);
        };
        let start = last - Duration::seconds(POLL_OVERLAP_SECONDS);
        start.max(earliest)
    }

    async fn write_cursor(&self, repository_id: Uuid, at: DateTime<Utc>) {
        if let Err(error) = self
            .cache
            .set(
                &format!("{CURSOR_NAMESPACE}-{repository_id}"),
                at.to_rfc3339_opts(SecondsFormat::Millis, true),
                StdDuration::from_secs(u64::try_from(POLL_MAX_LOOKBACK_SECONDS * 2).unwrap_or(0)),
            )
            .await
        {
            tracing::debug!("Production review poll: {error}");
        }
    }

    /// The repository a tick began with last. None when that is not known: the tick begins with
    /// the first.
    async fn last_repository(&self) -> Option<Uuid> {
        match self.cache.get(LAST_REPOSITORY_KEY).await {
            Ok(kept) => Uuid::parse_str(&kept?).ok(),
            Err(error) => {
                tracing::debug!("Production review poll: {error}");
                None
            }
        }
    }

    async fn keep_last_repository(&self, repository_id: Uuid) {
        let kept_for =
            StdDuration::from_secs(u64::try_from(POLL_MAX_LOOKBACK_SECONDS * 2).unwrap_or(0));
        let kept = self
            .cache
            .set(LAST_REPOSITORY_KEY, repository_id.to_string(), kept_for)
            .await;
        if let Err(error) = kept {
            tracing::debug!("Production review poll: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn at(minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 18, 10, minute, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn the_next_poll_goes_on_from_now_or_from_the_page_the_host_stopped_at() {
        assert_eq!(next_cursor(at(0), at(10), None), at(10));
        assert_eq!(next_cursor(at(0), at(30), Some(at(5))), at(10));
        // A page that moved nothing on goes on from now.
        assert_eq!(next_cursor(at(5), at(30), Some(at(5))), at(30));
        assert_eq!(next_cursor(at(0), at(30), Some(at(31))), at(30));
    }

    #[test]
    fn what_a_host_said_of_an_author_is_kept_in_one_character() {
        for access in [
            AuthorWriteAccess::CanWrite,
            AuthorWriteAccess::CannotWrite,
            AuthorWriteAccess::NotSaid,
        ] {
            assert_eq!(read_kept_access(kept_access(access)), Some(access));
        }
        assert_eq!(read_kept_access("x"), None);
    }
}

#[cfg(test)]
#[path = "poller_tests.rs"]
mod coverage_tests;
