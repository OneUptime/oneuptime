//! One production review, done (Node's `ProductionReviewRunner`).
//!
//! A review the queue claimed is carried out here, on the OneUptime server: nothing is cloned
//! and nothing the pull request holds is run. In order:
//!
//! 1. The repository, still connected to the project - through the GitHub App, or its GitLab,
//!    Forgejo or Gitea connection - and still asking for reviews when OneUptime started this
//!    one on its own.
//! 2. The pull request as it is now - open, its head, its files and their diff - read from its
//!    host. A closed one is not reviewed; a draft is reviewed only when someone asked.
//! 3. What its code is in production: the services the repository serves, what production does
//!    with their code (shared by the repository's pull requests), matched against the change;
//!    the watched tables it changes, and the sensitive data it writes ([`DataReads`]).
//! 4. OneUptime AI's read of what to watch, when production says something and AI may run.
//! 5. The pull request's one comment, written or edited - the review, a link to it on a public
//!    repository, or nothing at all when OneUptime started the review, production has nothing
//!    to say about the change and no comment was there before - with its check run, its commit
//!    status and its suggested changes on their lines.
//! 6. The review kept on the task - its page in Code - and the task done, or queued again when
//!    the pull request was asked about while it ran.
//!
//! Several are at work at once, each behind the job that began it: a slow model has the time its
//! provider gives it, and the review that waits for it holds up no other.
//!
//! No review is lost with its server: one that shuts down hands back what it still reads for, and
//! the next tick queues again what a server left behind that went away without a word.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_cache::AtomicCacheBackend;
use ou_code_host::github::app::check_runs::CheckRunContent;
use ou_code_host::hosts::types::{
    CodeHostChangedFile, CodeHostLineComment, CodeHostPullRequestDetails,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_runtime::{job_time, StartupGate};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::sync::OnceCell;
use uuid::Uuid;

use super::ai::{self, ProductionReviewDiffInput};
use super::ask::{pull_request_closed_message, repository_not_connected_message};
use super::at_work::{ClaimedReview, ReviewsAtWork};
use super::composer::{
    check_titles, compose, compose_check_run, compose_suggestion, compose_suggestions_body,
    suggested_points, summarize, CommentInput,
};
use super::diff::{read_changed_code, ChangedCode, PullRequestFileInput};
use super::findings::{Findings, FindingsInput, FindingsReads, PullRequestMetadata};
use super::host::{
    GitHubReviewedRepository, LineSuggestion, ProductionReviewHost, ProductionReviewHosts,
    ReviewHostError, ReviewedRepository,
};
use super::limits::PRODUCTION_REVIEW_LIMITS;
use super::queue::{ProductionReviewQueue, ReviewRun, PRODUCTION_REVIEW_RETRY_SECONDS};
use super::report::{
    has_production_signal, has_signal, posting as posting_of, sensitive_data_posting,
    ProductionReviewAiNote, ProductionReviewAiNoteCode, ProductionReviewDataImpactJson,
    ProductionReviewPosting, ProductionReviewPullRequestContent, ProductionReviewPullRequestJson,
    ProductionReviewReport, ProductionReviewSection, ProductionReviewSloFreezeCheckEnforcement,
    ProductionReviewTrigger, SensitiveDataPosting,
};
use super::repository_profile::{RepositoryProductionProfile, RepositoryProfile};
use super::scope::{touched_services, ProductionReviewScope};
use super::sensitive_report::{
    fails_check, merge_caught_leaks, points, ProductionReviewLeakJson,
    ProductionReviewSensitiveDataJson, SensitiveDataAiNoteCode,
};
use super::task_context::{
    reviewed_pull_request, ProductionReviewContextUpdate, ProductionReviewTaskContext,
    ReviewedPullRequest,
};
use crate::code_fix::github_review::GitHubTaskContext;
use crate::code_fix::github_run_reply::build_run_url;
use crate::code_fix::telemetry_scope::RepositoryServices;
use crate::run_queue::HEARTBEAT_TIMEOUT_MINUTES;
use crate::service::ProjectLlm;
use crate::slo_budget::{resolve_slo_freeze_check_enforcement, SloFreezeCheckEnforcementInput};

/// The files of a pull request read from its host (`MAX_FILES_READ`).
const MAX_FILES_READ: usize = PRODUCTION_REVIEW_LIMITS.max_files_read;

/// A repository's AI reads of the day are counted under this cache name (`AI_READS_NAMESPACE`).
const AI_READS_NAMESPACE: &str = "production-review-ai-reads";

/// The longest one review takes, but for what it waits for the answers of a model.
const REVIEW_TIME_LIMIT: Duration = Duration::from_secs(9 * 60);

/// Why a review did not post: kept on the task as its error message.
pub const PRODUCTION_REVIEW_OFF_MESSAGE: &str =
    "Production review was turned off for this repository before this review started.";
pub const NOTHING_TO_REVIEW_MESSAGE: &str = "This production review does not say what to review.";

/// `getPullRequestDraftMessage`.
pub fn pull_request_draft_message(term: &str) -> String {
    format!("The {term} is a draft. It is reviewed once it is marked ready for review, or when someone asks.")
}

/// `getProductionReviewFailedMessage`: kept once a review was tried again and failed again.
pub fn production_review_failed_message(product_name: &str, term: &str) -> String {
    format!("{product_name} could not finish this production review, even after trying again. A push to the {term}, or Review again, starts a new one.")
}

/// The name a review's check run has in a pull request's checks (`getProductionReviewCheckName`).
pub fn production_review_check_name(product_name: &str) -> String {
    format!("{product_name} production review")
}

/// Today, as the AI read limits count days: the UTC date (`getUtcDay`).
pub fn utc_day(now: DateTime<Utc>) -> String {
    now.format("%Y-%m-%d").to_string()
}

/// A file's name before the pull request renamed it, its own name when it did not (`oldPathOf`).
pub fn old_path_of(path: &str, files: &[CodeHostChangedFile]) -> String {
    files
        .iter()
        .find(|file| file.filename == path)
        .and_then(|file| file.previous_filename.clone())
        .filter(|previous| !previous.is_empty())
        .unwrap_or_else(|| path.to_string())
}

/// What one review leaves behind (`ProductionReviewRunResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProductionReviewRunResult {
    pub report: Option<ProductionReviewReport>,
    pub posted: ProductionReviewPosting,
    pub skipped_because: Option<String>,
}

/// What the review reads of the data the change touches, beyond production's telemetry: the
/// watched tables its migrations and dbt models change (Node's `ProductionReviewDataImpact`),
/// the sensitive data it writes to telemetry, exposes in a store or adds a column for (Node's
/// `ProductionReviewSensitiveData`), and OneUptime AI's read of that section (Node's
/// `PullRequestLeakReview`). Data Observability's and Data Security's to answer.
#[async_trait]
pub trait DataReads: Send + Sync {
    /// The watched tables the change's files change, with what depends on them.
    async fn data_impact(
        &self,
        project_id: Uuid,
        files: &[CodeHostChangedFile],
        service_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<ProductionReviewDataImpactJson>, String>;

    /// The Sensitive data section of the change, read from its diff.
    async fn sensitive_data(
        &self,
        input: SensitiveDataInput<'_>,
    ) -> Result<ProductionReviewSensitiveDataJson, String>;

    /// What OneUptime AI's read of the Sensitive data section is given, as one hash
    /// (`PullRequestLeakReview.getInputHash`): the same hash, the same read.
    fn leak_input_hash(
        &self,
        pull_request_title: &str,
        points: &[ProductionReviewLeakJson],
        files: &[LeakFile],
    ) -> String;

    /// OneUptime AI's read of the Sensitive data section (`PullRequestLeakReview.read`): the
    /// section as it read it, and why it did not when it did not. Never fails the review.
    async fn leak_review(&self, input: LeakReviewInput<'_>) -> LeakReviewResult;
}

/// Whether the repository is private, asked of its host once and only when something needs it.
#[async_trait]
pub trait RepositoryPrivacy: Send + Sync {
    /// A host that cannot say is no private repository's.
    async fn is_private(&self) -> bool;
}

/// What the Sensitive data section is read for.
#[derive(Clone, Copy)]
pub struct SensitiveDataInput<'a> {
    pub project_id: Uuid,
    pub code_repository_id: Uuid,
    pub files: &'a [CodeHostChangedFile],
    pub services: &'a [crate::code_fix::telemetry_scope::ScopedService],
    pub is_fail_on: bool,
    pub now: DateTime<Utc>,
    /// Whether the repository is private: what Data Security knows of a migration's table is
    /// read for a private repository alone.
    pub privacy: &'a dyn RepositoryPrivacy,
}

impl std::fmt::Debug for SensitiveDataInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SensitiveDataInput")
            .field("project_id", &self.project_id)
            .field("code_repository_id", &self.code_repository_id)
            .field("files", &self.files.len())
            .field("is_fail_on", &self.is_fail_on)
            .finish_non_exhaustive()
    }
}

/// A file OneUptime AI's read of the Sensitive data section is given (`PullRequestLeakFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakFile {
    pub path: String,
    pub patch: Option<String>,
}

/// What OneUptime AI's read of the Sensitive data section is asked with.
#[derive(Debug, Clone, Copy)]
pub struct LeakReviewInput<'a> {
    pub project_id: Uuid,
    pub ai_run_id: Uuid,
    pub pull_request_title: &'a str,
    pub section: &'a ProductionReviewSensitiveDataJson,
    pub files: &'a [LeakFile],
    /// The repository's pick of LLM provider for its production reviews.
    pub picked_llm_provider_id: Option<Uuid>,
}

/// What OneUptime AI's read of the Sensitive data section answered (`PullRequestLeakReviewResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct LeakReviewResult {
    pub section: ProductionReviewSensitiveDataJson,
    pub note: Option<SensitiveDataAiNoteCode>,
}

/// `keepLeakRead`: the last read of the Sensitive data section, kept for a review whose points
/// and diff are the same - each point in the words it was read in, in its order, and the ones
/// it left out left out again, but never one the check fails on now.
pub fn keep_leak_read(
    current: &ProductionReviewSensitiveDataJson,
    previous: &ProductionReviewSensitiveDataJson,
) -> ProductionReviewSensitiveDataJson {
    let order: Vec<&str> = previous
        .points
        .iter()
        .map(|point| point.key.as_str())
        .collect();
    let read_of = |key: &str| previous.points.iter().find(|point| point.key == key);
    let mut kept: Vec<ProductionReviewLeakJson> = current
        .points
        .iter()
        .filter(|point| read_of(&point.key).is_some() || point.fails_check)
        .map(|point| match read_of(&point.key) {
            Some(read) => ProductionReviewLeakJson {
                text: read.text.clone(),
                fix: read.fix.clone(),
                is_ai_worded: read.is_ai_worded,
                suggestion: read.suggestion.clone().or_else(|| point.suggestion.clone()),
                ..point.clone()
            },
            None => point.clone(),
        })
        .collect();
    // JavaScript's indexOf: a key the last read did not hold is -1, before every other.
    let position = |key: &str| -> i64 {
        order
            .iter()
            .position(|known| *known == key)
            .and_then(|index| i64::try_from(index).ok())
            .unwrap_or(-1)
    };
    kept.sort_by(|a, b| {
        b.fails_check
            .cmp(&a.fails_check)
            .then_with(|| position(&a.key).cmp(&position(&b.key)))
    });
    let dropped = current.points.len().saturating_sub(kept.len());
    ProductionReviewSensitiveDataJson {
        points: kept,
        dropped_count: u64::try_from(dropped).unwrap_or(0),
        is_ai_read: true,
        ..current.clone()
    }
}

/// The repository, as a review reads it (`CODE_HOST_REPOSITORY_SELECT` and its review's
/// settings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryUnderReview {
    pub id: Uuid,
    pub provider: CodeRepositoryType,
    pub github_app_installation_id: Option<String>,
    pub is_production_review_enabled: bool,
    pub pull_request_content: ProductionReviewPullRequestContent,
    pub llm_provider_id: Option<Uuid>,
    pub is_fail_on_leak_enabled: bool,
    /// Its labels' names and slugs.
    pub label_names: Vec<String>,
}

/// Carries out the reviews the queue hands it.
#[derive(Clone)]
pub struct ProductionReviewRunner {
    pool: PgPool,
    queue: ProductionReviewQueue,
    hosts: ProductionReviewHosts,
    scope: Arc<ProductionReviewScope>,
    profile: Arc<RepositoryProfile>,
    findings: Arc<FindingsReads>,
    llm: Arc<dyn ProjectLlm>,
    data: Option<Arc<dyn DataReads>>,
    counters: Option<Arc<dyn AtomicCacheBackend>>,
    products: Option<ServerProducts>,
    gate: Option<StartupGate>,
    at_work: Arc<ReviewsAtWork>,
    dashboard_url: String,
    product_name: String,
}

impl std::fmt::Debug for ProductionReviewRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProductionReviewRunner")
            .field("reads_data", &self.data.is_some())
            .finish_non_exhaustive()
    }
}

/// A review that could not be done now, worth trying again: a host or a store that could not
/// be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewFailed(pub String);

impl std::fmt::Display for ReviewFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<ReviewHostError> for ReviewFailed {
    fn from(error: ReviewHostError) -> Self {
        Self(error.message)
    }
}

impl From<sqlx::Error> for ReviewFailed {
    fn from(error: sqlx::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<ou_db_pg::DbError> for ReviewFailed {
    fn from(error: ou_db_pg::DbError) -> Self {
        Self(error.to_string())
    }
}

/// A question asked of a host at most once (`askOnce`): the first call asks it, every call
/// after answers what it answered.
struct AskedOnce<'a> {
    host: &'a dyn ProductionReviewHost,
    answer: OnceCell<Option<bool>>,
}

impl AskedOnce<'_> {
    async fn is_public(&self) -> Option<bool> {
        *self
            .answer
            .get_or_init(|| async { self.host.is_repository_public().await })
            .await
    }
}

#[async_trait]
impl RepositoryPrivacy for AskedOnce<'_> {
    async fn is_private(&self) -> bool {
        self.is_public().await == Some(false)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_production_review_report(
    reviewed: &ReviewedPullRequest,
    github: Option<&GitHubTaskContext>,
    pull_request: &CodeHostPullRequestDetails,
    review: &ProductionReviewTaskContext,
    trigger: Option<ProductionReviewTrigger>,
    changed: &ChangedCode,
    scope: &RepositoryServices,
    findings: Findings,
    data_impact: Vec<ProductionReviewDataImpactJson>,
    sensitive_data: Option<ProductionReviewSensitiveDataJson>,
    now: DateTime<Utc>,
) -> ProductionReviewReport {
    let title_limit = PRODUCTION_REVIEW_LIMITS.max_title_length;
    let mut report = ProductionReviewReport {
        pull_request: ProductionReviewPullRequestJson {
            number: reviewed.number,
            title: crate::code_task::present::utf16_prefix(&pull_request.title, title_limit)
                .to_string(),
            url: [
                pull_request.html_url.clone(),
                reviewed.url.clone().unwrap_or_default(),
                github
                    .map(|github| {
                        format!(
                            "https://github.com/{}/{}/pull/{}",
                            github.organization_name, github.repository_name, reviewed.number
                        )
                    })
                    .unwrap_or_default(),
            ]
            .into_iter()
            .find(|url| !url.is_empty())
            .unwrap_or_default(),
            author_login: pull_request.author_login.clone(),
            head_sha: pull_request.head_sha.clone(),
            base_ref_name: Some(pull_request.base_ref_name.clone()),
            is_from_fork: pull_request.is_from_fork,
            // Its pushes are reviewed on their own only when it is.
            is_author_trusted: Some(review.is_author_trusted()),
        },
        reviewed_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        trigger: trigger.unwrap_or(ProductionReviewTrigger::OneUptime),
        changed_file_count: (changed.file_count as u64).max(pull_request.changed_files_count),
        code_file_count: changed.code_file_count as u64,
        services: findings.services,
        no_services_reason: None,
        exceptions: findings.exceptions,
        operations: findings.operations,
        hot_functions: findings.hot_functions,
        incidents: findings.incidents,
        suspect_deploys: findings.suspect_deploys,
        suspect_commits: (!findings.suspect_commits.is_empty()).then_some(findings.suspect_commits),
        data_impact: Some(data_impact),
        sensitive_data,
        slo_error_budget: findings.slo_error_budget,
        points: Vec::new(),
        ai_note: None,
        llm_provider: None,
        unread_sections: findings.unread_sections,
        posting: ProductionReviewPosting::None,
        is_public_repository: None,
        comment_url: None,
        is_comment_refused: None,
    };
    if scope.services.is_empty() {
        if let Some(gap) = scope.gap {
            report.no_services_reason = Some(gap.as_str().to_string());
        }
    }
    report
}

impl ProductionReviewRunner {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pool: PgPool,
        queue: ProductionReviewQueue,
        hosts: ProductionReviewHosts,
        scope: Arc<ProductionReviewScope>,
        profile: Arc<RepositoryProfile>,
        findings: Arc<FindingsReads>,
        llm: Arc<dyn ProjectLlm>,
        dashboard_url: impl Into<String>,
        product_name: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            queue,
            hosts,
            scope,
            profile,
            findings,
            llm,
            data: None,
            counters: None,
            products: None,
            gate: None,
            at_work: Arc::new(ReviewsAtWork::new()),
            dashboard_url: dashboard_url.into(),
            product_name: product_name.into(),
        }
    }

    /// Reads the data the change touches with `data`; without it, both sections are said unread.
    #[must_use]
    pub fn with_data_reads(mut self, data: Arc<dyn DataReads>) -> Self {
        self.data = Some(data);
        self
    }

    /// Counts a repository's AI reads of the day in `counters`.
    #[must_use]
    pub fn with_counters(mut self, counters: Arc<dyn AtomicCacheBackend>) -> Self {
        self.counters = Some(counters);
        self
    }

    /// Reviews nothing while the server has Code switched off.
    #[must_use]
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.products = Some(products);
        self
    }

    /// Begins no review, and hands back those it reads for, once `gate` shuts the server down.
    #[must_use]
    pub fn with_gate(mut self, gate: StartupGate) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Begins every review that is due and has room here, those among them that a server left
    /// behind: each goes on behind this. How many.
    pub async fn begin_due_reviews(&self) -> Result<usize, sqlx::Error> {
        self.queue_silent_again().await?;
        let mut begun = 0;
        while let Some(claimed) = self.claim_next().await? {
            let runner = self.clone();
            self.at_work
                .begin(async move { runner.work_on(claimed).await });
            begun += 1;
        }
        Ok(begun)
    }

    /// Waits until each review it began is done, or handed back as the server shuts down.
    pub async fn finish(&self) {
        self.at_work.finish().await;
    }

    /// The next review that is due and has room here, claimed. None once the server shuts down, nor
    /// while it has Code switched off: a review that is due waits then, and runs once Code is on
    /// again.
    async fn claim_next(&self) -> Result<Option<ClaimedReview>, sqlx::Error> {
        if self
            .gate
            .as_ref()
            .is_some_and(StartupGate::is_shutting_down)
        {
            return Ok(None);
        }
        if let Some(products) = &self.products {
            if products.off_reason(ProductKey::Code).await.is_some() {
                return Ok(None);
            }
        }
        self.at_work.claim(&self.queue).await
    }

    /// Does the review `claimed`, and then, in its place, the next that is due by then.
    async fn work_on(&self, claimed: ClaimedReview) {
        let mut next = Some(claimed);
        while let Some(claimed) = next {
            self.run_claimed(&claimed.run, REVIEW_TIME_LIMIT).await;
            drop(claimed);
            next = self.claim_next().await.unwrap_or_else(|error| {
                tracing::error!("The next production review that is due could not be read, so the next minute begins it: {error}");
                None
            });
        }
    }

    /// Queues the reviews again whose server went away in the middle: it crashed, or was stopped
    /// before it could hand them back. Each counts as one that failed, so a review no server gets
    /// through ends too.
    async fn queue_silent_again(&self) -> Result<(), sqlx::Error> {
        let since = Utc::now() - ChronoDuration::minutes(HEARTBEAT_TIMEOUT_MINUTES);
        for run in self.queue.silent(since).await? {
            tracing::warn!(run_id = %run.id, "The server that worked on a production review went silent.");
            self.came_to_nothing(&run, ChronoDuration::zero()).await;
        }
        Ok(())
    }

    /// `runClaimed`: one claimed review, to its end. One that fails, or is not through in
    /// `time_limit`, is tried a little later; one that failed again is kept, with what starts a new
    /// one. A server that shuts down hands it back, for the next one to do it at once.
    async fn run_claimed(&self, run: &ReviewRun, time_limit: Duration) {
        let posts = AtomicBool::new(false);
        let reviewed = tokio::select! {
            biased;
            () = self.shuts_down_while_it_reads(&posts) => {
                if let Err(error) = self.queue.hand_back(run).await {
                    tracing::error!(run_id = %run.id, "Could not hand a production review back as the server shuts down: {error}");
                }
                return;
            }
            reviewed = job_time::within(time_limit, self.review(run, &posts)) => reviewed,
        };
        let why = match reviewed {
            Some(Ok(_)) => return,
            Some(Err(error)) => error.to_string(),
            None => format!("not through after {} seconds", time_limit.as_secs()),
        };
        tracing::error!(run_id = %run.id, "Production review failed: {why}");
        self.came_to_nothing(
            run,
            ChronoDuration::seconds(PRODUCTION_REVIEW_RETRY_SECONDS),
        )
        .await;
    }

    /// Resolves once the server shuts down, unless the review `posts` by then what it found: that
    /// takes a moment, and done again, some of it would be on the pull request twice.
    async fn shuts_down_while_it_reads(&self, posts: &AtomicBool) {
        match &self.gate {
            Some(gate) => gate.wait_for_shutdown().await,
            None => std::future::pending().await,
        }
        if posts.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
    }

    /// Has a review that came to nothing done again after `again_after`, or ends it when that was
    /// tried before.
    async fn came_to_nothing(&self, run: &ReviewRun, again_after: ChronoDuration) {
        let request_number = run.review().map_or(0, |review| review.request_number());
        let provider = reviewed_pull_request(run.task_context.as_ref())
            .map_or(CodeRepositoryType::GitHub, |reviewed| reviewed.provider);
        let message =
            production_review_failed_message(&self.product_name, provider.pull_request_term());
        if let Err(error) = self
            .queue
            .fail(run, request_number, &message, Some(again_after))
            .await
        {
            tracing::error!(run_id = %run.id, "Could not record that a production review failed: {error}");
        }
    }

    /// The repository a review is of, read as OneUptime itself.
    async fn repository(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<Option<RepositoryUnderReview>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "_id", "repositoryHostedAt", "gitHubAppInstallationId",
                      "isProductionReviewEnabled", "productionReviewPullRequestContent",
                      "productionReviewLlmProviderId", "isProductionReviewFailOnLeakEnabled"
               FROM "CodeRepository"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(repository_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let labels = sqlx::query(
            r#"SELECT "Label"."name", "Label"."slug" FROM "CodeRepositoryLabel"
               JOIN "Label" ON "Label"."_id" = "CodeRepositoryLabel"."labelId"
               WHERE "CodeRepositoryLabel"."codeRepositoryId" = $1 AND "Label"."deletedAt" IS NULL"#,
        )
        .bind(repository_id)
        .fetch_all(&self.pool)
        .await?;
        let mut label_names = Vec::new();
        for label in &labels {
            for column in ["name", "slug"] {
                if let Some(name) = label
                    .try_get::<Option<String>, _>(column)?
                    .filter(|name| !name.trim().is_empty())
                {
                    label_names.push(name);
                }
            }
        }
        Ok(Some(RepositoryUnderReview {
            id: row.try_get("_id")?,
            provider: CodeRepositoryType::read(
                row.try_get::<Option<String>, _>("repositoryHostedAt")?
                    .as_deref(),
            ),
            github_app_installation_id: row.try_get("gitHubAppInstallationId")?,
            is_production_review_enabled: row
                .try_get::<Option<bool>, _>("isProductionReviewEnabled")?
                == Some(true),
            pull_request_content: ProductionReviewPullRequestContent::read(
                row.try_get::<Option<String>, _>("productionReviewPullRequestContent")?
                    .as_deref(),
            ),
            llm_provider_id: row.try_get("productionReviewLlmProviderId")?,
            is_fail_on_leak_enabled: row
                .try_get::<Option<bool>, _>("isProductionReviewFailOnLeakEnabled")?
                == Some(true),
            label_names,
        }))
    }

    /// A review that ends without reviewing: done, and why (`skip`).
    async fn skip(
        &self,
        run: &ReviewRun,
        review: &ProductionReviewTaskContext,
        message: String,
    ) -> Result<ProductionReviewRunResult, ReviewFailed> {
        self.queue
            .finish(
                run,
                review.request_number(),
                None,
                &ProductionReviewContextUpdate::default(),
                Some(&message),
            )
            .await?;
        Ok(ProductionReviewRunResult {
            report: None,
            posted: ProductionReviewPosting::None,
            skipped_because: Some(message),
        })
    }

    /// `review`: the review itself, which sets `posts` before it writes anything to the pull
    /// request. Fails on a failure worth trying again - a host or a database that could not be
    /// reached.
    pub async fn review(
        &self,
        run: &ReviewRun,
        posts: &AtomicBool,
    ) -> Result<ProductionReviewRunResult, ReviewFailed> {
        let review = run.review();
        let reviewed = reviewed_pull_request(run.task_context.as_ref());
        let github = GitHubTaskContext::read(run.task_context.as_ref());
        let (Some(review), Some(reviewed)) = (review.clone(), reviewed) else {
            self.queue
                .finish(
                    run,
                    review.map_or(0, |review| review.request_number()),
                    None,
                    &ProductionReviewContextUpdate::default(),
                    Some(NOTHING_TO_REVIEW_MESSAGE),
                )
                .await?;
            return Ok(ProductionReviewRunResult {
                report: None,
                posted: ProductionReviewPosting::None,
                skipped_because: None,
            });
        };
        let project_id = run.project_id;
        let term = reviewed.provider.pull_request_term();
        let repository = match run.code_repository_id {
            Some(id) => self.repository(project_id, id).await?,
            None => None,
        };
        let github_repository = github.as_ref().map(|github| GitHubReviewedRepository {
            installation_id: github.installation_id.clone(),
            organization_name: github.organization_name.clone(),
            repository_name: github.repository_name.clone(),
        });
        let host = match &repository {
            Some(repository) => {
                self.hosts
                    .open(
                        project_id,
                        &ReviewedRepository {
                            id: repository.id,
                            provider: repository.provider,
                            github_app_installation_id: repository
                                .github_app_installation_id
                                .clone(),
                        },
                        reviewed.provider,
                        github_repository.as_ref(),
                    )
                    .await?
            }
            None => None,
        };
        let (Some(repository), Some(host)) = (repository, host) else {
            return self
                .skip(
                    run,
                    &review,
                    repository_not_connected_message(reviewed.provider),
                )
                .await;
        };
        let trigger = review.trigger();
        if trigger == Some(ProductionReviewTrigger::PullRequestChanged)
            && !repository.is_production_review_enabled
        {
            return self
                .skip(run, &review, PRODUCTION_REVIEW_OFF_MESSAGE.to_string())
                .await;
        }
        let pull_request = host.get_pull_request(reviewed.number).await?;
        if !pull_request.is_open {
            return self
                .skip(run, &review, pull_request_closed_message(term))
                .await;
        }
        if pull_request.is_draft && trigger == Some(ProductionReviewTrigger::PullRequestChanged) {
            return self
                .skip(run, &review, pull_request_draft_message(term))
                .await;
        }
        let listed = host.list_files(&pull_request, MAX_FILES_READ).await?;
        let files = listed.files;
        let inputs: Vec<PullRequestFileInput> = files
            .iter()
            .map(|file| PullRequestFileInput {
                filename: file.filename.clone(),
                previous_filename: file.previous_filename.clone(),
                status: file.status.clone(),
                patch: file.patch.clone(),
            })
            .collect();
        let changed = read_changed_code(&inputs, listed.has_more);
        let now = Utc::now();
        let scope = self.scope.get(project_id, repository.id).await?;
        let touched: Vec<_> = touched_services(&scope.services, &changed)
            .into_iter()
            .cloned()
            .collect();
        let profile = if !scope.services.is_empty() && !changed.files.is_empty() {
            self.profile
                .get(project_id, repository.id, &scope.services)
                .await
        } else {
            RepositoryProductionProfile {
                read_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
                traffic: Vec::new(),
                operations: Vec::new(),
                code_locations: Vec::new(),
                functions: Vec::new(),
                suspect_deploys: Vec::new(),
                unread: Vec::new(),
            }
        };
        let enforcement = resolve_slo_freeze_check_enforcement(&SloFreezeCheckEnforcementInput {
            repository_labels: &repository.label_names,
            pull_request_labels: &pull_request.labels,
            pull_request_body: pull_request.body.as_deref(),
            task_context_enforcement: task_enforcement(review.enforce_slo_deploy_freeze()),
        });
        let metadata = PullRequestMetadata {
            title: Some(pull_request.title.clone()),
            branch_name: Some(pull_request.head_ref_name.clone()),
            labels: pull_request.labels.clone(),
            body: pull_request.body.clone(),
        };
        let commit_reader = host.commit_reader();
        let base_commit_sha = pull_request
            .diff_refs
            .as_ref()
            .map(|refs| refs.base_sha.clone());
        let mut findings = self
            .findings
            .find(FindingsInput {
                project_id,
                changed: &changed,
                services: &scope.services,
                touched: &touched,
                profile: &profile,
                now,
                commit_reader: commit_reader.as_deref(),
                base_commit_sha: base_commit_sha.as_deref(),
                base_ref_name: Some(pull_request.base_ref_name.as_str()),
                pull_request: Some(&metadata),
                slo_freeze_check_enforcement: Some(enforcement),
            })
            .await;
        let asked = AskedOnce {
            host: host.as_ref(),
            answer: OnceCell::new(),
        };
        let (data_impact, sensitive_data) = self
            .read_data_and_sensitive_sections(
                project_id,
                &repository,
                &files,
                &scope.services,
                now,
                &asked,
                &mut findings.unread_sections,
            )
            .await;
        let mut report = build_production_review_report(
            &reviewed,
            github.as_ref(),
            &pull_request,
            &review,
            trigger,
            &changed,
            &scope,
            findings,
            data_impact,
            sensitive_data,
            now,
        );
        let mut update = ProductionReviewContextUpdate {
            reviewed_head_sha: Some(pull_request.head_sha.clone()),
            ..ProductionReviewContextUpdate::default()
        };
        self.add_ai_read(
            run,
            &review,
            &mut report,
            &files,
            &changed,
            &repository,
            now,
            &mut update,
        )
        .await;
        // Each leak the review posts, remembered once on the pull request's review; one a
        // later review no longer finds, as fixed. A section that could not be read says nothing
        // of what was fixed.
        if let Some(section) = &report.sensitive_data {
            update.caught_leaks = Some(merge_caught_leaks(
                review.caught_leaks(),
                &section.points,
                now,
            ));
        }
        // The model may have taken long. Where the task is gone by now, or another server's, as this
        // one was not heard of, nothing is posted.
        if self.queue.at_work(run).await?.is_none() {
            return Ok(ProductionReviewRunResult {
                report: None,
                posted: ProductionReviewPosting::None,
                skipped_because: None,
            });
        }
        posts.store(true, Ordering::SeqCst);
        self.post(
            run,
            &review,
            host.as_ref(),
            &pull_request,
            &files,
            &repository,
            &mut report,
            &mut update,
            &asked,
        )
        .await?;
        let outcome = json!({
            "summary": summarize(&report, term),
            "filesChanged": [],
            "productionReview": report,
        });
        self.queue
            .finish(run, review.request_number(), Some(&outcome), &update, None)
            .await?;
        let posted = report.posting;
        Ok(ProductionReviewRunResult {
            report: Some(report),
            posted,
            skipped_because: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn read_data_and_sensitive_sections(
        &self,
        project_id: Uuid,
        repository: &RepositoryUnderReview,
        files: &[CodeHostChangedFile],
        services: &[crate::code_fix::telemetry_scope::ScopedService],
        now: DateTime<Utc>,
        asked: &AskedOnce<'_>,
        unread_sections: &mut Vec<ProductionReviewSection>,
    ) -> (
        Vec<ProductionReviewDataImpactJson>,
        Option<ProductionReviewSensitiveDataJson>,
    ) {
        let service_ids: Vec<Uuid> = services.iter().map(|service| service.id).collect();
        // The watched tables its migrations and dbt models change, and the sensitive data it
        // writes: read whether or not the repository serves a service.
        let mut data_impact = Vec::new();
        let mut sensitive_data = None;
        match &self.data {
            Some(data) => {
                match data.data_impact(project_id, files, &service_ids, now).await {
                    Ok(impact) => data_impact = impact,
                    Err(error) => {
                        tracing::error!("Production review: the data the pull request changes could not be read: {error}");
                        unread_sections.push(ProductionReviewSection::Data);
                    }
                }
                // Whether anyone on the internet can read the repository: asked of the host
                // once, and only when something needs it.
                match data
                    .sensitive_data(SensitiveDataInput {
                        project_id,
                        code_repository_id: repository.id,
                        files,
                        services,
                        is_fail_on: repository.is_fail_on_leak_enabled,
                        now,
                        privacy: asked,
                    })
                    .await
                {
                    Ok(section) => sensitive_data = Some(section),
                    Err(error) => {
                        tracing::error!("Production review: the sensitive data the pull request writes could not be read: {error}");
                        unread_sections.push(ProductionReviewSection::SensitiveData);
                    }
                }
            }
            None => {
                unread_sections.push(ProductionReviewSection::Data);
                unread_sections.push(ProductionReviewSection::SensitiveData);
            }
        }
        (data_impact, sensitive_data)
    }

    /// `addAiRead`: OneUptime AI's reads, added to the report when AI may run - the project's AI
    /// switch is on, the pull request and the repository have reads left today, and what a read
    /// is given is not what the last one answered (whose answer is kept instead). Two reads,
    /// each only when it has something to read: what to watch, when production says something
    /// about the change ([`ai::read`]); the Sensitive data section, when its rules found
    /// something ([`DataReads::leak_review`]). One review is one of the day's reads, however
    /// many of the two it makes.
    #[allow(clippy::too_many_arguments)]
    async fn add_ai_read(
        &self,
        run: &ReviewRun,
        review: &ProductionReviewTaskContext,
        report: &mut ProductionReviewReport,
        files: &[CodeHostChangedFile],
        changed: &ChangedCode,
        repository: &RepositoryUnderReview,
        now: DateTime<Utc>,
        update: &mut ProductionReviewContextUpdate,
    ) {
        let wants_production_read = has_production_signal(report);
        let wants_leak_read = !points(report.sensitive_data.as_ref()).is_empty();
        if !wants_production_read && !wants_leak_read {
            return;
        }
        let project_id = run.project_id;
        if !self.llm.is_project_ai_enabled(project_id).await {
            if wants_production_read {
                report.ai_note = Some(ProductionReviewAiNote {
                    code: ProductionReviewAiNoteCode::AiOff,
                    message: None,
                });
            }
            if let Some(section) = report.sensitive_data.as_mut().filter(|_| wants_leak_read) {
                section.ai_note = Some(SensitiveDataAiNoteCode::AiOff);
            }
            return;
        }
        let previous: Option<ProductionReviewReport> = run
            .task_outcome
            .as_ref()
            .and_then(|outcome| outcome.get("productionReview"))
            .and_then(|report| serde_json::from_value(report.clone()).ok());

        // What to watch: kept from the last read when it read the same.
        let diff_inputs: Vec<ProductionReviewDiffInput> = files
            .iter()
            .map(|file| ProductionReviewDiffInput {
                path: file.filename.clone(),
                patch: file.patch.clone(),
            })
            .collect();
        let diff_text = ai::build_diff_text(&diff_inputs, changed);
        let input_hash = ai::input_hash(report, &diff_text);
        let mut needs_production_read = wants_production_read;
        if wants_production_read && review.ai_input_hash() == Some(input_hash.as_str()) {
            if let Some(previous) = previous
                .as_ref()
                .filter(|previous| !previous.points.is_empty())
            {
                // The read they came from, and the provider that made it.
                report.points = previous.points.clone();
                if previous.llm_provider.is_some() {
                    report.llm_provider = previous.llm_provider.clone();
                }
                needs_production_read = false;
            }
        }

        // The Sensitive data section: kept from the last read when it read the same.
        let leak_files: Vec<LeakFile> = files
            .iter()
            .map(|file| LeakFile {
                path: file.filename.clone(),
                patch: file.patch.clone(),
            })
            .collect();
        let leak_input_hash = match (&self.data, &report.sensitive_data) {
            (Some(data), Some(section)) => {
                data.leak_input_hash(&report.pull_request.title, &section.points, &leak_files)
            }
            _ => String::new(),
        };
        let mut needs_leak_read = wants_leak_read;
        if wants_leak_read
            && review.sensitive_data_ai_input_hash() == Some(leak_input_hash.as_str())
        {
            let previous_section = previous
                .as_ref()
                .and_then(|previous| previous.sensitive_data.as_ref())
                .filter(|section| section.is_ai_read);
            if let (Some(current), Some(previous_section)) =
                (report.sensitive_data.as_ref(), previous_section)
            {
                report.sensitive_data = Some(keep_leak_read(current, previous_section));
                needs_leak_read = false;
            }
        }
        if !needs_production_read && !needs_leak_read {
            return;
        }

        let day = utc_day(now);
        let reads_today = if review.ai_read_day() == Some(day.as_str()) {
            review.ai_reads_today()
        } else {
            0
        };
        if reads_today >= u64::from(PRODUCTION_REVIEW_LIMITS.max_ai_reads_per_pull_request_per_day)
            || !self.take_repository_ai_read(repository.id, &day).await
        {
            if needs_production_read {
                report.ai_note = Some(ProductionReviewAiNote {
                    code: ProductionReviewAiNoteCode::DailyLimit,
                    message: None,
                });
            }
            if let Some(section) = report.sensitive_data.as_mut().filter(|_| needs_leak_read) {
                section.ai_note = Some(SensitiveDataAiNoteCode::DailyLimit);
            }
            return;
        }
        update.ai_read_day = Some(day);
        update.ai_reads_today = Some(reads_today + 1);

        if needs_production_read {
            // The provider the read uses: the repository's pick when the project may use it,
            // else what it falls back to; with no pick, each call resolves the project's
            // provider.
            let choice = self
                .llm
                .decide_llm_provider(project_id, repository.llm_provider_id)
                .await;
            if let Some(activity) = &choice.activity {
                report.llm_provider = serde_json::to_value(activity).ok();
            }
            let result = ai::read(
                self.llm.as_ref(),
                project_id,
                run.id,
                report,
                &diff_text,
                choice.llm_provider_id,
            )
            .await;
            report.points = result.points;
            match result.note {
                Some(note) => report.ai_note = Some(note),
                None => update.ai_input_hash = Some(input_hash),
            }
        }

        if needs_leak_read {
            if let (Some(data), Some(section)) = (&self.data, report.sensitive_data.as_ref()) {
                let read = data
                    .leak_review(LeakReviewInput {
                        project_id,
                        ai_run_id: run.id,
                        pull_request_title: &report.pull_request.title,
                        section,
                        files: &leak_files,
                        picked_llm_provider_id: repository.llm_provider_id,
                    })
                    .await;
                let mut section = read.section;
                match read.note {
                    Some(note) => section.ai_note = Some(note),
                    None => update.sensitive_data_ai_input_hash = Some(leak_input_hash),
                }
                report.sensitive_data = Some(section);
            }
        }
    }

    /// `takeRepositoryAiRead`: one of the repository's AI reads of the day, taken - or false
    /// when they are used up. A cache that cannot be reached does not stop a read: the project's
    /// own daily AI limits still hold.
    async fn take_repository_ai_read(&self, repository_id: Uuid, day: &str) -> bool {
        let Some(counters) = &self.counters else {
            return true;
        };
        match counters
            .increment_if_below(
                &format!("{AI_READS_NAMESPACE}-{repository_id}:{day}"),
                1,
                u64::from(PRODUCTION_REVIEW_LIMITS.max_ai_reads_per_repository_per_day),
                Duration::from_secs(2 * 24 * 60 * 60),
            )
            .await
        {
            Ok(count) => count.is_some(),
            Err(error) => {
                tracing::debug!("Production review: could not count a repository's AI reads, reading anyway: {error}");
                true
            }
        }
    }

    /// `post`: the pull request's one comment - the review, or a link on a public repository -
    /// written or edited in place, or nothing when OneUptime started the review, production has
    /// nothing to say and there is no comment to bring up to date; with its check run on GitHub,
    /// its commit status elsewhere, and its suggested changes on their lines.
    #[allow(clippy::too_many_arguments)]
    async fn post(
        &self,
        run: &ReviewRun,
        review: &ProductionReviewTaskContext,
        host: &dyn ProductionReviewHost,
        pull_request: &CodeHostPullRequestDetails,
        files: &[CodeHostChangedFile],
        repository: &RepositoryUnderReview,
        report: &mut ProductionReviewReport,
        update: &mut ProductionReviewContextUpdate,
        asked: &AskedOnce<'_>,
    ) -> Result<(), ReviewFailed> {
        let is_quiet = !has_signal(report)
            && review.comment_id().is_none()
            && review.trigger() == Some(ProductionReviewTrigger::PullRequestChanged);
        let review_url = build_run_url(&self.dashboard_url, run.project_id, run.id);
        if is_quiet && !host.writes_check_runs() {
            report.posting = ProductionReviewPosting::None;
            self.write_commit_status(run, host, repository, report, &review_url)
                .await;
            return Ok(());
        }
        let is_public = asked.is_public().await;
        let posting = posting_of(repository.pull_request_content, is_public);
        let review_command = host.review_command().await;
        let sensitive_posting = sensitive_data_posting(repository.pull_request_content, is_public);
        if is_quiet {
            report.posting = ProductionReviewPosting::None;
        } else {
            report.posting = posting;
            report.is_public_repository = Some(is_public == Some(true));
            let body = compose(&self.comment_input(
                report,
                posting,
                &review_url,
                run,
                review_command.clone(),
                review,
                repository,
                is_public,
                host,
                sensitive_posting,
            ));
            match host
                .write_comment(
                    u64::try_from(pull_request.number).unwrap_or(0),
                    if pull_request.html_url.is_empty() {
                        &report.pull_request.url
                    } else {
                        &pull_request.html_url
                    },
                    review.comment_id(),
                    &body,
                )
                .await
            {
                Ok(comment) => {
                    update.comment_id = Some(comment.comment_id);
                    update.comment_url = Some(comment.html_url.clone());
                    update.comment_posting = Some(posting);
                    report.comment_url = Some(comment.html_url).filter(|url| !url.is_empty());
                    if review.comment_id() != update.comment_id {
                        if let Err(error) = self.queue.keep_comment(run, update).await {
                            tracing::warn!(run_id = %run.id, "Production review: its comment could not be kept before the review is through: {error}");
                        }
                    }
                }
                Err(error) => {
                    // A GitLab, Forgejo or Gitea that would not let the token comment keeps the
                    // review here, its page says why: trying again would be refused again.
                    if host.provider() == CodeRepositoryType::GitHub || !error.is_comment_refusal()
                    {
                        return Err(error.into());
                    }
                    tracing::info!(run_id = %run.id, "Production review: the {}'s host refused its comment, so it is kept in Code only: {error}", host.pull_request_term());
                    report.posting = ProductionReviewPosting::None;
                    report.is_comment_refused = Some(true);
                }
            }
        }
        let input = self.comment_input(
            report,
            posting,
            &review_url,
            run,
            review_command,
            review,
            repository,
            is_public,
            host,
            sensitive_posting,
        );
        // The check reads the report as it is now.
        let check = compose_check_run(&input);
        self.write_check(run, review, host, report, update, &check, &review_url)
            .await;
        self.write_commit_status(run, host, repository, report, &review_url)
            .await;
        if !is_quiet {
            self.write_suggestions(
                run,
                review,
                host,
                pull_request,
                files,
                report,
                update,
                &input,
            )
            .await;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn comment_input<'a>(
        &self,
        report: &'a ProductionReviewReport,
        posting: ProductionReviewPosting,
        review_url: &str,
        run: &ReviewRun,
        review_command: Option<String>,
        review: &ProductionReviewTaskContext,
        repository: &RepositoryUnderReview,
        is_public: Option<bool>,
        host: &dyn ProductionReviewHost,
        sensitive_posting: SensitiveDataPosting,
    ) -> CommentInput<'a> {
        CommentInput {
            report,
            posting,
            review_url: review_url.to_string(),
            dashboard_url: self.dashboard_url.clone(),
            project_id: run.project_id.to_string(),
            product_name: self.product_name.clone(),
            review_command,
            updates_on_push: review.is_author_trusted() && repository.is_production_review_enabled,
            is_public_repository: is_public,
            pull_request_term: host.pull_request_term(),
            asks_again_in_product: host.provider() != CodeRepositoryType::GitHub,
            sensitive_data_posting: Some(sensitive_posting),
        }
    }

    /// `writeCheck`: the review as a GitHub check run on the pull request's head, edited in
    /// place while the head is the same. One that cannot be written never fails the review.
    #[allow(clippy::too_many_arguments)]
    async fn write_check(
        &self,
        run: &ReviewRun,
        review: &ProductionReviewTaskContext,
        host: &dyn ProductionReviewHost,
        report: &ProductionReviewReport,
        update: &mut ProductionReviewContextUpdate,
        check: &super::composer::CheckRunText,
        review_url: &str,
    ) {
        let head_sha = &report.pull_request.head_sha;
        if !host.writes_check_runs() || head_sha.is_empty() {
            return;
        }
        let content = CheckRunContent {
            name: production_review_check_name(&self.product_name),
            head_sha: head_sha.clone(),
            conclusion: check.conclusion,
            title: check.title.clone(),
            summary: check.summary.clone(),
            details_url: review_url.to_string(),
            external_id: run.id.to_string(),
        };
        match host
            .write_check_run(review.check_run_id(), review.check_run_head_sha(), &content)
            .await
        {
            Ok(Some(written)) => {
                update.check_run_id = Some(written.check_run_id);
                update.check_run_head_sha = Some(head_sha.clone());
            }
            Ok(None) => {}
            Err(error) => {
                tracing::info!(run_id = %run.id, "Production review: its check run could not be written, so the review stands without it: {error}")
            }
        }
    }

    /// `writeCommitStatus`: GitLab, Forgejo and Gitea - the review's commit status on the pull
    /// request's head, only for a repository that asked its check to fail on a leak. Nothing
    /// when the section could not be read; one that cannot be written never fails the review.
    async fn write_commit_status(
        &self,
        run: &ReviewRun,
        host: &dyn ProductionReviewHost,
        repository: &RepositoryUnderReview,
        report: &ProductionReviewReport,
        review_url: &str,
    ) {
        let head_sha = &report.pull_request.head_sha;
        let Some(section) = &report.sensitive_data else {
            return;
        };
        if !host.writes_commit_statuses()
            || !repository.is_fail_on_leak_enabled
            || head_sha.is_empty()
        {
            return;
        }
        let is_failure = fails_check(Some(section));
        if let Err(error) = host
            .write_commit_status(
                head_sha,
                is_failure,
                &production_review_check_name(&self.product_name),
                if is_failure {
                    check_titles::SENSITIVE_DATA_FAILS
                } else {
                    check_titles::NO_LEAK_FAILS
                },
                review_url,
            )
            .await
        {
            tracing::info!(run_id = %run.id, "Production review: its commit status could not be written, so the review stands without it: {error}");
        }
    }

    /// `writeSuggestions`: the suggested change of each new point, on its line, in the host's own
    /// review comments - a point's suggestion once, however many pushes show it, and only where
    /// the comment shows the section at all. One the host refuses is not posted; the review
    /// never fails for it.
    #[allow(clippy::too_many_arguments)]
    async fn write_suggestions(
        &self,
        run: &ReviewRun,
        review: &ProductionReviewTaskContext,
        host: &dyn ProductionReviewHost,
        pull_request: &CodeHostPullRequestDetails,
        files: &[CodeHostChangedFile],
        report: &ProductionReviewReport,
        update: &mut ProductionReviewContextUpdate,
        input: &CommentInput<'_>,
    ) {
        if !host.writes_suggestions()
            || input.sensitive_data_posting == Some(SensitiveDataPosting::None)
            || report.pull_request.head_sha.is_empty()
        {
            return;
        }
        let posted = review.suggested_leak_keys();
        let fresh: Vec<_> = suggested_points(report)
            .into_iter()
            .filter(|point| !posted.contains(&point.key))
            .collect();
        if fresh.is_empty() {
            return;
        }
        let format = host.line_suggestion_format().await;
        let suggestions: Vec<LineSuggestion> = fresh
            .iter()
            .map(|point| LineSuggestion {
                key: point.key.clone(),
                comment: CodeHostLineComment {
                    path: point.path.clone(),
                    old_path: Some(old_path_of(&point.path, files)),
                    line: point
                        .suggestion
                        .as_ref()
                        .map_or(0, |suggestion| suggestion.end_line),
                    body: compose_suggestion(point, format),
                },
            })
            .collect();
        let body = compose_suggestions_body(input, fresh.len() as u64, format);
        match host
            .write_suggestions(pull_request, &body, &suggestions)
            .await
        {
            Ok(taken) if !taken.is_empty() => {
                let mut kept: Vec<String> = posted;
                kept.extend(taken);
                let skip = kept.len().saturating_sub(100);
                update.suggested_leak_keys = Some(kept.into_iter().skip(skip).collect());
            }
            Ok(_) => {}
            Err(error) => {
                tracing::info!(run_id = %run.id, "Production review: its suggested changes could not be posted on their lines, so the comment holds them alone: {error}")
            }
        }
    }
}

/// What the review's task asks of its SLO freeze check (`enforceSloDeployFreeze`): Node's
/// `true` asks action, `"action_required"` and `"failure"` themselves.
fn task_enforcement(value: Option<&Value>) -> Option<ProductionReviewSloFreezeCheckEnforcement> {
    match value? {
        Value::Bool(true) => Some(ProductionReviewSloFreezeCheckEnforcement::ActionRequired),
        Value::String(mode) if mode == "action_required" => {
            Some(ProductionReviewSloFreezeCheckEnforcement::ActionRequired)
        }
        Value::String(mode) if mode == "failure" => {
            Some(ProductionReviewSloFreezeCheckEnforcement::Failure)
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod runner_tests;

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::super::ask::REPOSITORY_NOT_CONNECTED_MESSAGE;
    use super::*;

    #[test]
    fn the_messages_are_said_in_the_hosts_words() {
        assert_eq!(
            pull_request_closed_message("merge request"),
            "The merge request is closed, so it was not reviewed."
        );
        assert_eq!(
            pull_request_draft_message("pull request"),
            "The pull request is a draft. It is reviewed once it is marked ready for review, or when someone asks."
        );
        assert_eq!(
            production_review_failed_message("OneUptime", "pull request"),
            "OneUptime could not finish this production review, even after trying again. A push to the pull request, or Review again, starts a new one."
        );
        assert_eq!(
            repository_not_connected_message(CodeRepositoryType::GitHub),
            REPOSITORY_NOT_CONNECTED_MESSAGE
        );
        assert_eq!(
            repository_not_connected_message(CodeRepositoryType::GitLab),
            "This repository's connection to GitLab no longer works - its access token was refused, or the connection is gone - so it was not reviewed."
        );
        assert_eq!(
            production_review_check_name("Acme"),
            "Acme production review"
        );
    }

    #[test]
    fn a_day_is_the_utc_date_and_a_renamed_file_keeps_its_old_name() {
        let now = Utc
            .with_ymd_and_hms(2026, 12, 18, 23, 59, 0)
            .single()
            .unwrap_or_default();
        assert_eq!(utc_day(now), "2026-12-18");
        let files = vec![CodeHostChangedFile {
            filename: "src/new.ts".to_string(),
            previous_filename: Some("src/old.ts".to_string()),
            status: "renamed".to_string(),
            additions: 0,
            deletions: 0,
            patch: None,
        }];
        assert_eq!(old_path_of("src/new.ts", &files), "src/old.ts");
        assert_eq!(old_path_of("src/other.ts", &files), "src/other.ts");
    }

    #[test]
    fn the_tasks_own_freeze_opt_in_is_read_as_node_reads_it() {
        assert_eq!(
            task_enforcement(Some(&json!(true))),
            Some(ProductionReviewSloFreezeCheckEnforcement::ActionRequired)
        );
        assert_eq!(
            task_enforcement(Some(&json!("failure"))),
            Some(ProductionReviewSloFreezeCheckEnforcement::Failure)
        );
        assert_eq!(task_enforcement(Some(&json!(false))), None);
        assert_eq!(task_enforcement(None), None);
    }

    fn leak(key: &str, fails_check: bool, text: &str) -> ProductionReviewLeakJson {
        ProductionReviewLeakJson {
            key: key.to_string(),
            path: "src/a.ts".to_string(),
            fails_check,
            text: text.to_string(),
            fix: format!("fix {key}"),
            ..ProductionReviewLeakJson::default()
        }
    }

    #[test]
    fn the_last_leak_read_is_kept_in_its_words_and_order_but_never_without_a_failing_point() {
        let previous = ProductionReviewSensitiveDataJson {
            points: vec![
                ProductionReviewLeakJson {
                    is_ai_worded: true,
                    ..leak("b", false, "read b")
                },
                leak("a", false, "read a"),
            ],
            is_ai_read: true,
            ..ProductionReviewSensitiveDataJson::default()
        };
        let current = ProductionReviewSensitiveDataJson {
            points: vec![
                leak("a", false, "rule a"),
                leak("b", false, "rule b"),
                // Left out by the last read and not failing: left out again.
                leak("c", false, "rule c"),
                // New and failing: never left out, before the others.
                leak("d", true, "rule d"),
            ],
            more_count: 2,
            ..ProductionReviewSensitiveDataJson::default()
        };
        let kept = keep_leak_read(&current, &previous);
        assert_eq!(
            kept.points
                .iter()
                .map(|point| (point.key.as_str(), point.text.as_str()))
                .collect::<Vec<_>>(),
            [("d", "rule d"), ("b", "read b"), ("a", "read a")]
        );
        assert!(kept.points[1].is_ai_worded);
        assert_eq!((kept.dropped_count, kept.more_count), (1, 2));
        assert!(kept.is_ai_read);
    }
}
