//! The production reviews waiting to be done, and what each is asked (Node's
//! `ProductionReviewQueue`).
//!
//! A pull request has one production review task - a code-fix run of the
//! `GitHubPullRequestProductionReview` recipe, its repository's, named by the pull request in its
//! context (`github` on GitHub, `codeHostPullRequest` on GitLab, Forgejo and Gitea) - reviewed
//! again in place every time it is asked: a push, a command, Review again. The same task, so the
//! pull request's one comment and its one page in Code always show the latest.
//!
//! - [`ProductionReviewQueue::request`] records the ask under a lock on the pull request: a task
//!   for it, `Queued`, or the ask added to the one it has (`requestNumber`). A burst of pushes
//!   asks five times and is reviewed once: a review waits [`PRODUCTION_REVIEW_DEBOUNCE_SECONDS`]
//!   after the latest ask before it is due.
//! - [`ProductionReviewQueue::claim_due`] hands the worker the next review that is due, claimed
//!   `Queued` -> `Running` by one conditional update, so two workers never review one at once.
//! - [`ProductionReviewQueue::finish`] keeps what the review found and, under the same lock,
//!   marks it `Completed` - or `Queued` again, when it was asked again while it ran, so the
//!   latest push is never left unreviewed.
//! - A review whose server stops is `Queued` again: handed back by a server that shuts down
//!   ([`ProductionReviewQueue::hand_back`]), or found silent, as one that failed is
//!   ([`ProductionReviewQueue::fail`]). It only reads, and edits the comment it wrote
//!   ([`ProductionReviewQueue::keep_comment`]), so doing it again is safe.
//!
//! The server does the work (the review runner); no Runner is ever handed one.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_code_host::kind::CodeRepositoryType;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::report::ProductionReviewTrigger;
use super::task_context::{
    reviewed_pull_request, safe_integer, ProductionReviewContextUpdate, ProductionReviewTaskContext,
};
use crate::code_fix::task_number::next_task_number;
use crate::code_task::present::{utf16_len, utf16_prefix};
use crate::llm::is_js_white_space;
use crate::run_queue::Heartbeat;

/// How long a review waits after the latest ask, so a burst is reviewed once
/// (`PRODUCTION_REVIEW_DEBOUNCE_SECONDS`).
pub const PRODUCTION_REVIEW_DEBOUNCE_SECONDS: i64 = 60;

/// How long a review that failed waits before it is tried again, and how often
/// (`PRODUCTION_REVIEW_RETRY_SECONDS`, `PRODUCTION_REVIEW_MAX_FAILED_ATTEMPTS`).
pub const PRODUCTION_REVIEW_RETRY_SECONDS: i64 = 120;
pub const PRODUCTION_REVIEW_MAX_FAILED_ATTEMPTS: u64 = 2;

/// How many reviews are looked at for the next one to do (`QUEUE_READ_SIZE`).
const QUEUE_READ_SIZE: i64 = 100;

/// The lock on a pull request's review (`LOCK_NAMESPACE`), and how long it lasts.
const LOCK_NAMESPACE: &str = "ProductionReview.pullRequest";
const LOCK_TIMEOUT: StdDuration = StdDuration::from_millis(15_000);

/// The recipe a review task runs.
pub const PRODUCTION_REVIEW_TASK_TYPE: &str = "GitHubPullRequestProductionReview";

/// A task's title, at most (`toTaskTitle`'s `max`).
const MAX_TASK_TITLE_LENGTH: usize = 120;

/// The longest error a run keeps (`AIRun.errorMessage`, varchar 500).
const MAX_ERROR_MESSAGE_LENGTH: usize = 500;

/// What a queued review that names no pull request ends with.
pub const NO_PULL_REQUEST_TO_REVIEW_MESSAGE: &str =
    "This production review does not say which pull request to review.";

/// The statuses a run ends in (`AIRunStatusHelper.terminalStatuses`).
const TERMINAL_STATUSES: [&str; 5] = ["Completed", "NoFixFound", "Error", "Cancelled", "Stale"];

/// The host a review's pull request is reached on, as its ask names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewedHost {
    /// A GitHub pull request, reached through the App's installation
    /// (`GitHubProductionReviewRequest`).
    GitHub {
        installation_id: String,
        organization_name: String,
        repository_name: String,
    },
    /// A merge request on GitLab, or a pull request on Forgejo or Gitea, reached through the
    /// repository's connection (`CodeHostProductionReviewRequest`).
    CodeHost {
        /// GitLab, or Forgejo (Gitea too).
        provider: CodeRepositoryType,
        /// Its page on the host; an ask that does not say keeps the one known.
        pull_request_url: Option<String>,
    },
}

/// An ask for a review of a pull request (`ProductionReviewRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductionReviewRequest {
    pub project_id: Uuid,
    pub code_repository_id: Uuid,
    pub pull_request_number: u64,
    pub pull_request_title: String,
    pub head_sha: String,
    pub is_from_fork: bool,
    pub trigger: ProductionReviewTrigger,
    /// Whether the pull request's author can write to the repository.
    pub is_author_trusted: bool,
    pub requested_by_login: Option<String>,
    /// The person who asked in OneUptime (Review again).
    pub requested_by_user_id: Option<Uuid>,
    /// Due at once: a person asked and waits. A push waits a little.
    pub is_immediate: bool,
    pub host: ReviewedHost,
}

impl ProductionReviewRequest {
    /// The host its pull request is on (`isCodeHostReviewRequest`).
    fn provider(&self) -> CodeRepositoryType {
        match &self.host {
            ReviewedHost::GitHub { .. } => CodeRepositoryType::GitHub,
            ReviewedHost::CodeHost { provider, .. } => *provider,
        }
    }
}

/// A review task as the queue reads it (`RUN_SELECT`): its outcome too, since a review keeps
/// the last one's AI read when nothing it read changed.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewRun {
    pub id: Uuid,
    pub project_id: Uuid,
    pub status: Option<String>,
    pub attempt_count: i32,
    pub task_context: Option<Value>,
    pub task_outcome: Option<Value>,
    pub code_repository_id: Option<Uuid>,
    pub created_at: Option<DateTime<Utc>>,
}

impl ReviewRun {
    fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            status: row.try_get("status")?,
            attempt_count: row.try_get::<Option<i32>, _>("attemptCount")?.unwrap_or(0),
            task_context: row.try_get("taskContext")?,
            task_outcome: row.try_get("taskOutcome")?,
            code_repository_id: row.try_get("codeRepositoryId")?,
            created_at: row.try_get("createdAt")?,
        })
    }

    /// The task's review, when it is whole ([`ProductionReviewTaskContext::read`]).
    pub fn review(&self) -> Option<ProductionReviewTaskContext> {
        ProductionReviewTaskContext::read(self.task_context.as_ref())
    }

    /// Its context with `changes` made to its review.
    fn context_with(&self, changes: Map<String, Value>) -> Value {
        let mut context = match &self.task_context {
            Some(Value::Object(context)) => context.clone(),
            _ => Map::new(),
        };
        if let Some(review) = self.review() {
            let mut review = review.as_map().clone();
            review.extend(changes);
            context.insert("productionReview".to_string(), Value::Object(review));
        }
        Value::Object(context)
    }
}

/// The columns every step reads.
const RUN_COLUMNS: &str = r#""_id", "projectId", "status", "attemptCount", "taskContext",
    "taskOutcome", "codeRepositoryId", "createdAt""#;

/// How a finished review ended (`ProductionReviewFinishOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishOutcome {
    Completed,
    /// Asked again while it ran: queued for the newer ask.
    QueuedAgain,
    /// Stopped, or taken up by another server, while it ran.
    Gone,
}

/// A pull request's title as a task's title (`toTaskTitle`): one line, held to its length.
pub fn to_task_title(title: &str) -> String {
    let one_line = title
        .split(is_js_white_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if utf16_len(&one_line) > MAX_TASK_TITLE_LENGTH {
        format!(
            "{}…",
            utf16_prefix(&one_line, MAX_TASK_TITLE_LENGTH - 1).trim_end_matches(is_js_white_space)
        )
    } else {
        one_line
    }
}

/// When a review is due (`getDueAt`): [`PRODUCTION_REVIEW_DEBOUNCE_SECONDS`] after the ask it
/// answers - or, after a failure, [`PRODUCTION_REVIEW_RETRY_SECONDS`] after that. An ask whose
/// time cannot be read counts from now.
pub fn due_at(review: &ProductionReviewTaskContext, now: DateTime<Utc>) -> DateTime<Utc> {
    let requested_at = DateTime::parse_from_rfc3339(review.requested_at())
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or(now);
    requested_at + Duration::seconds(PRODUCTION_REVIEW_DEBOUNCE_SECONDS)
}

/// A time as JavaScript's `toISOString` writes it.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The production reviews waiting to be done, on `pool`, each pull request's under its lock in
/// `locks`.
#[derive(Clone)]
pub struct ProductionReviewQueue {
    pool: PgPool,
    locks: Semaphore,
}

/// The stores are not printed.
impl std::fmt::Debug for ProductionReviewQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProductionReviewQueue")
            .finish_non_exhaustive()
    }
}

impl ProductionReviewQueue {
    pub fn new(pool: PgPool, locks: Semaphore) -> Self {
        Self { pool, locks }
    }

    /// `findTask`: the pull request's review task, or none - the first run of the recipe in the
    /// repository whose context names the pull request, under `github` for a GitHub
    /// repository, `codeHostPullRequest` for any other.
    pub async fn find_task(
        &self,
        project_id: Uuid,
        code_repository_id: Uuid,
        pull_request_number: u64,
        provider: CodeRepositoryType,
    ) -> Result<Option<ReviewRun>, sqlx::Error> {
        let names = if matches!(
            provider,
            CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo
        ) {
            json!({ "codeHostPullRequest": { "pullRequestNumber": pull_request_number } })
        } else {
            json!({ "github": { "pullRequestNumber": pull_request_number } })
        };
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {RUN_COLUMNS} FROM "AIRun"
               WHERE "projectId" = $1 AND "runType" = 'CodeFix'
                 AND "codeFixTaskType" = '{PRODUCTION_REVIEW_TASK_TYPE}'
                 AND "codeRepositoryId" = $2 AND "codeTaskId" IS NULL
                 AND "taskContext" @> $3::jsonb AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT 1"#
        )))
        .bind(project_id)
        .bind(code_repository_id)
        .bind(names)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(ReviewRun::from_row).transpose()
    }

    /// `request`: asks for a review of the pull request - its task, created or asked again.
    /// A lock that cannot be had (Valkey down) does not stop it: the ask is then recorded
    /// without it.
    pub async fn request(
        &self,
        request: &ProductionReviewRequest,
    ) -> Result<ReviewRun, sqlx::Error> {
        let lock = self
            .lock(request.code_repository_id, request.pull_request_number)
            .await;
        let asked = self.request_under_lock(request).await;
        self.unlock(lock).await;
        asked
    }

    async fn request_under_lock(
        &self,
        request: &ProductionReviewRequest,
    ) -> Result<ReviewRun, sqlx::Error> {
        let task = self
            .find_task(
                request.project_id,
                request.code_repository_id,
                request.pull_request_number,
                request.provider(),
            )
            .await?;
        let Some(mut task) = task else {
            return self.create_task(request).await;
        };
        let now = Utc::now();
        let current = task.review();
        let mut review = current
            .as_ref()
            .map(|review| review.as_map().clone())
            .unwrap_or_default();
        let request_number = current.as_ref().map_or(0, |review| review.request_number()) + 1;
        review.insert("requestNumber".to_string(), json!(request_number));
        review.insert("requestedAt".to_string(), json!(requested_at(request, now)));
        review.insert("headSha".to_string(), json!(request.head_sha));
        review.insert("trigger".to_string(), json!(request.trigger.as_str()));
        review.insert(
            "isAuthorTrusted".to_string(),
            json!(request.is_author_trusted),
        );
        review.insert("failedAttempts".to_string(), json!(0));
        match &request.requested_by_login {
            Some(login) if !login.is_empty() => {
                review.insert("requestedByLogin".to_string(), json!(login));
            }
            _ => {
                review.remove("requestedByLogin");
            }
        }

        let mut task_context = match task.task_context.clone() {
            Some(Value::Object(context)) => context,
            _ => Map::new(),
        };
        match &request.host {
            ReviewedHost::CodeHost {
                provider,
                pull_request_url,
            } => {
                let earlier_url = task_context
                    .get("codeHostPullRequest")
                    .and_then(|earlier| earlier.get("pullRequestUrl"))
                    .and_then(Value::as_str)
                    .filter(|url| !url.is_empty())
                    .map(str::to_string);
                task_context.insert(
                    "codeHostPullRequest".to_string(),
                    code_host_context(
                        request,
                        *provider,
                        pull_request_url
                            .clone()
                            .filter(|url| !url.is_empty())
                            .or(earlier_url),
                    ),
                );
            }
            ReviewedHost::GitHub { .. } => {
                let mut github = github_context(request);
                // What an earlier ask's context keeps that a new one does not say.
                if let Some(acknowledgement) = task_context
                    .get("github")
                    .and_then(|earlier| earlier.get("acknowledgementCommentId"))
                    .filter(|id| safe_integer(Some(id), 1).is_some())
                {
                    github.insert(
                        "acknowledgementCommentId".to_string(),
                        acknowledgement.clone(),
                    );
                }
                task_context.insert("github".to_string(), Value::Object(github));
            }
        }
        task_context.insert("productionReview".to_string(), Value::Object(review));
        let task_context = Value::Object(task_context);

        let status = task.status.clone().unwrap_or_else(|| "Queued".to_string());
        // Done: queued again. Queued: due later, read as it is then. Running: queued again
        // when it finishes (`finish` sees the newer ask).
        let is_done = TERMINAL_STATUSES.contains(&status.as_str());
        let queued = if is_done {
            sqlx::query(
                r#"UPDATE "AIRun"
                   SET "status" = 'Queued', "taskContext" = $3, "errorMessage" = '',
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(task.id)
            .bind(&status)
            .bind(&task_context)
            .execute(&self.pool)
            .await?
            .rows_affected()
                == 1
        } else {
            false
        };
        sqlx::query(
            r#"UPDATE "AIRun"
               SET "taskContext" = COALESCE($2, "taskContext"), "title" = $3,
                   "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(task.id)
        .bind((!queued).then_some(&task_context))
        .bind(to_task_title(&request.pull_request_title))
        .execute(&self.pool)
        .await?;
        if queued {
            task.status = Some("Queued".to_string());
        }
        task.task_context = Some(task_context);
        Ok(task)
    }

    /// `createTask`: the pull request's review task, queued with its first ask, numbered as a
    /// code fix's first turn is.
    async fn create_task(
        &self,
        request: &ProductionReviewRequest,
    ) -> Result<ReviewRun, sqlx::Error> {
        let now = Utc::now();
        let mut review = Map::new();
        review.insert("requestNumber".to_string(), json!(1));
        review.insert("requestedAt".to_string(), json!(requested_at(request, now)));
        review.insert("headSha".to_string(), json!(request.head_sha));
        review.insert("trigger".to_string(), json!(request.trigger.as_str()));
        review.insert(
            "isAuthorTrusted".to_string(),
            json!(request.is_author_trusted),
        );
        if let Some(login) = request
            .requested_by_login
            .as_deref()
            .filter(|l| !l.is_empty())
        {
            review.insert("requestedByLogin".to_string(), json!(login));
        }
        let mut task_context = Map::new();
        match &request.host {
            ReviewedHost::CodeHost {
                provider,
                pull_request_url,
            } => {
                task_context.insert(
                    "codeHostPullRequest".to_string(),
                    code_host_context(
                        request,
                        *provider,
                        pull_request_url.clone().filter(|url| !url.is_empty()),
                    ),
                );
            }
            ReviewedHost::GitHub { .. } => {
                task_context.insert("github".to_string(), Value::Object(github_context(request)));
            }
        }
        task_context.insert("productionReview".to_string(), Value::Object(review));
        let task_context = Value::Object(task_context);
        let task_number = next_task_number(&self.pool, request.project_id).await;
        let id = Uuid::new_v4();
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType",
                 "status", "codeRepositoryId", "title", "taskContext", "taskNumber", "userId",
                 "attemptCount", "createdAt", "updatedAt", "createdByActorType")
               VALUES ($1, 1, $2, 'CodeFix', '{PRODUCTION_REVIEW_TASK_TYPE}', 'Queued', $3, $4,
                 $5, $6, $7, 0, now(), now(), 'System')
               RETURNING {RUN_COLUMNS}"#
        )))
        .bind(id)
        .bind(request.project_id)
        .bind(request.code_repository_id)
        .bind(to_task_title(&request.pull_request_title))
        .bind(&task_context)
        .bind(task_number)
        .bind(request.requested_by_user_id)
        .fetch_one(&self.pool)
        .await?;
        ReviewRun::from_row(&row)
    }

    /// `claimDue`: the oldest review due now, claimed for this worker - `Queued`, past its wait.
    /// The claim is one conditional update on the status and the attempt count, so a review
    /// another worker took is passed over. One at a time, as its turn comes: a server that stops
    /// leaves none it had not begun. None of `full_projects`, which this worker has no room for,
    /// hides another project's. A queued review that names no pull request ends in error.
    pub async fn claim_due(
        &self,
        now: DateTime<Utc>,
        full_projects: &[String],
    ) -> Result<Option<ReviewRun>, sqlx::Error> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", COALESCE("attemptCount", 0) AS "attemptCount", "taskContext"
               FROM "AIRun"
               WHERE "runType" = 'CodeFix' AND "codeFixTaskType" = '{PRODUCTION_REVIEW_TASK_TYPE}'
                 AND "status" = 'Queued' AND "deletedAt" IS NULL
                 AND "projectId"::text <> ALL($1)
               ORDER BY "createdAt" ASC
               LIMIT {QUEUE_READ_SIZE}"#
        )))
        .bind(full_projects)
        .fetch_all(&self.pool)
        .await?;
        for row in &rows {
            let id: Uuid = row.try_get("_id")?;
            let task_context: Option<Value> = row.try_get("taskContext")?;
            let Some(review) = ProductionReviewTaskContext::read(task_context.as_ref()) else {
                sqlx::query(
                    r#"UPDATE "AIRun"
                       SET "status" = 'Error', "completedAt" = $2, "errorMessage" = $3,
                           "version" = "version" + 1, "updatedAt" = now()
                       WHERE "_id" = $1 AND "status" = 'Queued' AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(now)
                .bind(NO_PULL_REQUEST_TO_REVIEW_MESSAGE)
                .execute(&self.pool)
                .await?;
                continue;
            };
            if due_at(&review, now) > now {
                continue;
            }
            let claimed = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "AIRun"
                   SET "status" = 'Running', "startedAt" = $3, "lastHeartbeatAt" = $3,
                       "attemptCount" = $2 + 1, "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = 'Queued' AND COALESCE("attemptCount", 0) = $2
                     AND "deletedAt" IS NULL
                   RETURNING {RUN_COLUMNS}"#
            )))
            .bind(id)
            .bind(row.try_get::<i32, _>("attemptCount")?)
            .bind(now)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(claimed) = claimed {
                return ReviewRun::from_row(&claimed).map(Some);
            }
        }
        Ok(None)
    }

    /// Says every `every` that the claimed review `run` is worked on, for as long as what this
    /// answers is held.
    pub(super) fn keep_alive(&self, run: &ReviewRun, every: StdDuration) -> Heartbeat {
        let (pool, id, attempt) = (self.pool.clone(), run.id, run.attempt_count);
        Heartbeat::start(async move {
            let mut beats = tokio::time::interval(every);
            // The first tick is at once: the review was just claimed.
            beats.tick().await;
            loop {
                beats.tick().await;
                let beat = sqlx::query(
                    r#"UPDATE "AIRun" SET "lastHeartbeatAt" = now()
                       WHERE "_id" = $1 AND "status" = 'Running' AND "attemptCount" = $2"#,
                )
                .bind(id)
                .bind(attempt)
                .execute(&pool)
                .await;
                if let Err(error) = beat {
                    tracing::warn!(run_id = %id, "could not say that a production review is worked on: {error}");
                }
            }
        })
    }

    /// The reviews of a server nothing was heard of since `since`: it went away in the middle.
    pub(super) async fn silent(&self, since: DateTime<Utc>) -> Result<Vec<ReviewRun>, sqlx::Error> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {RUN_COLUMNS} FROM "AIRun"
               WHERE "runType" = 'CodeFix' AND "codeFixTaskType" = '{PRODUCTION_REVIEW_TASK_TYPE}'
                 AND "status" = 'Running' AND "deletedAt" IS NULL
                 AND COALESCE("lastHeartbeatAt", "startedAt", "createdAt") < $1
               ORDER BY "createdAt" ASC
               LIMIT {QUEUE_READ_SIZE}"#
        )))
        .bind(since)
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(ReviewRun::from_row)
        .collect()
    }

    /// `finish`: keeps what a review found and ends it - `Completed`, or `Queued` again when the
    /// pull request was asked about again while it ran. Under the pull request's lock, so an ask
    /// that arrives now is never lost between the read and the write. `outcome` none leaves the
    /// task's outcome as it was; `error_message` says why a review ended without reviewing.
    pub async fn finish(
        &self,
        run: &ReviewRun,
        request_number: u64,
        outcome: Option<&Value>,
        update: &ProductionReviewContextUpdate,
        error_message: Option<&str>,
    ) -> Result<FinishOutcome, sqlx::Error> {
        let lock = self.lock_review_of(run).await;
        let finished = self
            .finish_under_lock(run, request_number, outcome, update, error_message)
            .await;
        self.unlock(lock).await;
        finished
    }

    async fn finish_under_lock(
        &self,
        run: &ReviewRun,
        request_number: u64,
        outcome: Option<&Value>,
        update: &ProductionReviewContextUpdate,
        error_message: Option<&str>,
    ) -> Result<FinishOutcome, sqlx::Error> {
        let Some(current) = self.at_work(run).await? else {
            return Ok(FinishOutcome::Gone);
        };
        let mut changes = update.defined_fields();
        changes.insert("failedAttempts".to_string(), json!(0));
        let task_context = current.context_with(changes);
        let asked_again = current
            .review()
            .is_some_and(|review| review.request_number() > request_number);
        let now = Utc::now();
        sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = $2, "taskContext" = $3,
                   "taskOutcome" = COALESCE($4, "taskOutcome"),
                   "completedAt" = COALESCE($5, "completedAt"), "errorMessage" = $6,
                   "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL"#,
        )
        .bind(current.id)
        .bind(if asked_again { "Queued" } else { "Completed" })
        .bind(task_context)
        .bind(outcome)
        .bind((!asked_again).then_some(now))
        .bind(utf16_prefix(
            error_message.unwrap_or_default(),
            MAX_ERROR_MESSAGE_LENGTH,
        ))
        .execute(&self.pool)
        .await?;
        Ok(if asked_again {
            FinishOutcome::QueuedAgain
        } else {
            FinishOutcome::Completed
        })
    }

    /// `fail`: a review that came to nothing - its host or the database could not be reached, or
    /// its server went away - is tried again after `again_after`, a few times; then it ends with
    /// why, as it does at once with none. A later push asks again either way.
    pub async fn fail(
        &self,
        run: &ReviewRun,
        request_number: u64,
        error_message: &str,
        again_after: Option<Duration>,
    ) -> Result<(), sqlx::Error> {
        let lock = self.lock_review_of(run).await;
        let failed = self
            .fail_under_lock(run, request_number, error_message, again_after)
            .await;
        self.unlock(lock).await;
        failed
    }

    async fn fail_under_lock(
        &self,
        run: &ReviewRun,
        request_number: u64,
        error_message: &str,
        again_after: Option<Duration>,
    ) -> Result<(), sqlx::Error> {
        let Some(current) = self.at_work(run).await? else {
            return Ok(());
        };
        let review = current.review();
        let asked_again = review
            .as_ref()
            .is_some_and(|review| review.request_number() > request_number);
        let failed_attempts = if asked_again {
            0
        } else {
            review.as_ref().map_or(0, |review| review.failed_attempts()) + 1
        };
        let try_again = asked_again
            || (again_after.is_some() && failed_attempts < PRODUCTION_REVIEW_MAX_FAILED_ATTEMPTS);
        let now = Utc::now();
        let mut changes = Map::new();
        changes.insert("failedAttempts".to_string(), json!(failed_attempts));
        if let Some(wait) = again_after.filter(|_| !asked_again) {
            // `requestedAt` is when the wait starts, and the wait is DEBOUNCE_SECONDS.
            let requested_at = now + wait - Duration::seconds(PRODUCTION_REVIEW_DEBOUNCE_SECONDS);
            changes.insert("requestedAt".to_string(), json!(iso(requested_at)));
        }
        let task_context = current.context_with(changes);
        if try_again {
            sqlx::query(
                r#"UPDATE "AIRun"
                   SET "status" = 'Queued', "taskContext" = $2,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL"#,
            )
            .bind(current.id)
            .bind(&task_context)
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query(
                r#"UPDATE "AIRun"
                   SET "status" = 'Error', "taskContext" = $2, "completedAt" = $3,
                       "errorMessage" = $4, "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL"#,
            )
            .bind(current.id)
            .bind(&task_context)
            .bind(now)
            .bind(utf16_prefix(error_message, MAX_ERROR_MESSAGE_LENGTH))
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Queues the review again that this server claimed and has not finished as it shuts down: the
    /// next server does it at once, and it does not count as failed. Whether it was.
    pub(super) async fn hand_back(&self, run: &ReviewRun) -> Result<bool, sqlx::Error> {
        let handed_back = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Queued', "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "status" = 'Running' AND "attemptCount" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run.id)
        .bind(run.attempt_count)
        .execute(&self.pool)
        .await?;
        Ok(handed_back.rows_affected() == 1)
    }

    /// Keeps the comment of `update`, which a review just wrote, before the review is through: cut
    /// off from here on, it is done again, and edits this comment.
    pub(super) async fn keep_comment(
        &self,
        run: &ReviewRun,
        update: &ProductionReviewContextUpdate,
    ) -> Result<(), sqlx::Error> {
        let lock = self.lock_review_of(run).await;
        let kept = self.keep_comment_under_lock(run, update).await;
        self.unlock(lock).await;
        kept
    }

    async fn keep_comment_under_lock(
        &self,
        run: &ReviewRun,
        update: &ProductionReviewContextUpdate,
    ) -> Result<(), sqlx::Error> {
        let Some(current) = self.at_work(run).await? else {
            return Ok(());
        };
        let comment = ProductionReviewContextUpdate {
            comment_id: update.comment_id,
            comment_url: update.comment_url.clone(),
            comment_posting: update.comment_posting,
            ..ProductionReviewContextUpdate::default()
        };
        sqlx::query(
            r#"UPDATE "AIRun"
               SET "taskContext" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL"#,
        )
        .bind(current.id)
        .bind(current.context_with(comment.defined_fields()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The run as it is now, while `run` is the attempt that works on it.
    pub(super) async fn at_work(&self, run: &ReviewRun) -> Result<Option<ReviewRun>, sqlx::Error> {
        Ok(self.read(run.id).await?.filter(|current| {
            current.status.as_deref() == Some("Running")
                && current.attempt_count == run.attempt_count
        }))
    }

    /// The run as it is now.
    pub async fn read(&self, run_id: Uuid) -> Result<Option<ReviewRun>, sqlx::Error> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {RUN_COLUMNS} FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(ReviewRun::from_row).transpose()
    }

    /// `lockReviewOf`: the lock on the pull request a run reviews, whichever host it is on - or
    /// none for a run that names none.
    async fn lock_review_of(&self, run: &ReviewRun) -> Option<HeldLock> {
        let reviewed = reviewed_pull_request(run.task_context.as_ref())?;
        let repository_id = run
            .code_repository_id
            .or_else(|| Uuid::parse_str(&reviewed.code_repository_id).ok())?;
        self.lock(repository_id, reviewed.number).await
    }

    /// The lock on the review of a repository's pull request, or none when it cannot be had:
    /// the step then goes ahead without it, as Node's does.
    async fn lock(&self, code_repository_id: Uuid, pull_request_number: u64) -> Option<HeldLock> {
        let mut request = LockRequest::new(
            LOCK_NAMESPACE,
            format!("{code_repository_id}:{pull_request_number}"),
        );
        request.lock_timeout = Some(LOCK_TIMEOUT);
        match self.locks.lock(request).await {
            Ok(lock) => Some(lock),
            Err(error) => {
                tracing::error!(
                    code_repository_id = %code_repository_id,
                    pull_request_number,
                    error = %error,
                    "could not lock the production review of a pull request; going ahead without the lock"
                );
                None
            }
        }
    }

    async fn unlock(&self, lock: Option<HeldLock>) {
        if let Some(lock) = lock {
            if let Err(error) = self.locks.release(&lock).await {
                tracing::error!(error = %error, "could not release a production review's lock");
            }
        }
    }
}

/// `getRequestedAt`: when an ask starts its wait - now, or, for a person who asked and waits,
/// as long ago as the wait, so it is due at once.
fn requested_at(request: &ProductionReviewRequest, now: DateTime<Utc>) -> String {
    if request.is_immediate {
        iso(now - Duration::seconds(PRODUCTION_REVIEW_DEBOUNCE_SECONDS))
    } else {
        iso(now)
    }
}

/// `buildCodeHostContext`: a pull request on GitLab, Forgejo or Gitea, as its task names it.
fn code_host_context(
    request: &ProductionReviewRequest,
    provider: CodeRepositoryType,
    url: Option<String>,
) -> Value {
    let mut context = Map::new();
    context.insert(
        "codeRepositoryId".to_string(),
        json!(request.code_repository_id.to_string()),
    );
    context.insert("provider".to_string(), json!(provider.as_str()));
    context.insert(
        "pullRequestNumber".to_string(),
        json!(request.pull_request_number),
    );
    context.insert(
        "isPullRequestFromFork".to_string(),
        json!(request.is_from_fork),
    );
    if let Some(url) = url {
        context.insert("pullRequestUrl".to_string(), json!(url));
    }
    if let Some(login) = request
        .requested_by_login
        .as_deref()
        .filter(|l| !l.is_empty())
    {
        context.insert("triggeredByLogin".to_string(), json!(login));
    }
    Value::Object(context)
}

/// `buildGitHubContext`: a GitHub pull request, as its task names it.
fn github_context(request: &ProductionReviewRequest) -> Map<String, Value> {
    let mut github = Map::new();
    if let ReviewedHost::GitHub {
        installation_id,
        organization_name,
        repository_name,
    } = &request.host
    {
        github.insert(
            "codeRepositoryId".to_string(),
            json!(request.code_repository_id.to_string()),
        );
        github.insert("installationId".to_string(), json!(installation_id));
        github.insert("organizationName".to_string(), json!(organization_name));
        github.insert("repositoryName".to_string(), json!(repository_name));
        github.insert("commandType".to_string(), json!("ProductionReview"));
        github.insert("instruction".to_string(), json!(""));
        github.insert(
            "pullRequestNumber".to_string(),
            json!(request.pull_request_number),
        );
        github.insert(
            "isPullRequestFromFork".to_string(),
            json!(request.is_from_fork),
        );
        if let Some(login) = request
            .requested_by_login
            .as_deref()
            .filter(|l| !l.is_empty())
        {
            github.insert("triggeredByLogin".to_string(), json!(login));
        }
    }
    github
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_one_line_held_to_its_length() {
        assert_eq!(to_task_title("  Fix\tthe\n checkout  "), "Fix the checkout");
        assert_eq!(to_task_title(""), "");
        let long = "a".repeat(130);
        let title = to_task_title(&long);
        assert_eq!(utf16_len(&title), 120);
        assert!(title.ends_with('…'));
        // No space is left before the ellipsis.
        let spaced = format!("{} {}", "a".repeat(118), "b".repeat(10));
        assert_eq!(to_task_title(&spaced), format!("{}…", "a".repeat(118)));
    }

    #[test]
    fn a_review_is_due_a_minute_after_its_ask() {
        let now = Utc::now();
        let review = ProductionReviewTaskContext::from_map(
            json!({ "requestNumber": 1, "requestedAt": "2026-12-18T10:00:00.000Z", "headSha": "a" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
        assert_eq!(iso(due_at(&review, now)), "2026-12-18T10:01:00.000Z");
        let unreadable = ProductionReviewTaskContext::from_map(
            json!({ "requestNumber": 1, "requestedAt": "soon", "headSha": "a" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
        assert_eq!(due_at(&unreadable, now), now + Duration::seconds(60));
    }
}
