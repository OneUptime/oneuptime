//! `CodeTaskAPI`'s writes, and the turns they make (Node's `CodeTaskRuns`):
//!
//! - `POST /code-task/create`: ask AI in a repository - a new task, its first turn.
//! - `POST /code-task/reply/:taskId`: the task's next turn, on the same branch.
//! - `POST /code-task/retry/:taskId` and `/retry-many`: the failed or stopped request asked
//!   again in its own words, counted against the person's Try again presses
//!   (`AutoRemediationRoundRateLimit`'s Try again bucket: 30 in 15 minutes).
//! - `POST /code-task/stop/:taskId`: the turn queued or at work stopped.
//!
//! Each is refused while the server has Code switched off (`refuseWhileOff(ProductKey.Code)`),
//! and asks what Code's page asks first: the caller may read the task or the repository, may
//! ask AI in it, and AI can work there now ([`super::gate`]). A turn is a queued code-fix run
//! of the `CodeRequest` recipe in the repository, which the Runner the repository picks takes
//! (`claim_next_code_fix_run`).
//!
//! A task takes one turn at a time: the check that its latest turn is no longer working and
//! the write of the next are held together by a lock on the task (`CodeTaskRuns.turn`, as Node
//! takes it), so two replies sent at the same moment make one turn.
//!
//! A fix OneUptime started (from an exception, a trace, an investigation...) is asked again
//! with the context it started with ([`super::fix_retry`]). A reply to such a task is a
//! request.
//!
//! A path outside Code may start a task as the fix of a problem - the Profiler's "Fix with AI"
//! on a slow function ([`start_task`]): it is written only while no fix of that problem is on
//! its way.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::{DateTime, Utc};
use ou_base_api::router::middleware_error_answer;
use ou_cache::redis_semaphore::{HeldLock, LockRequest};
use ou_code_host::github::binding::bound_installation_id;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};
use sqlx::types::Json as SqlJson;
use sqlx::Row;
use uuid::Uuid;

use super::access::{
    connection_summaries, not_reachable_message, ConnectionState, Repository,
    CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE, CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE,
};
use super::context::{carried_records, read_list, ContextBuilder, ContextInput};
use super::fix_retry;
use super::present::{
    is_js_space, is_valid_branch_name, js_trim, read_request, state_of, utf16_len, utf16_prefix,
};
use super::reads::{Turn, CODE_FIX};
use super::routes::{assert_branch_exists, param, read_ids, readable_task};
use super::{
    answer, assert_authenticated_project_member, body_of, caller, next_err, read_id, request_id_of,
    wire, CodeTaskApiState,
};
use crate::code_fix::github_review::GitHubTaskContext;
use crate::code_fix::on_its_way::{FixesOnTheirWay, Problem, RunFacts};
use crate::code_fix::rule_notes::{name_rules, StartedByRules};
use crate::code_fix::task_number::next_task_number;
use crate::production_review::ask::{
    pull_request_number_refused_message, read_pull_request_number, AskRefused, AskedRepository,
    PRODUCTION_REVIEWS_NOT_SERVED_MESSAGE, PRODUCTION_REVIEW_NO_PULL_REQUESTS_MESSAGE,
};
use crate::production_review::queue::{ProductionReviewRequest, ReviewedHost};
use crate::production_review::report::ProductionReviewTrigger;
use crate::production_review::task_context::{reviewed_pull_request, ProductionReviewTaskContext};

/// `CODE_TASK_BUSY_MESSAGE`.
pub const CODE_TASK_BUSY_MESSAGE: &str =
    "AI is still working on this task. Wait for it to finish, or stop it, before you reply.";

/// `CODE_TASK_PRODUCTION_REVIEW_REPLY_MESSAGE`.
pub const CODE_TASK_PRODUCTION_REVIEW_REPLY_MESSAGE: &str = "A production review is not a conversation: it is updated when its pull request changes, or when you press Review again. To change code, ask AI in the repository.";

/// What a task asked in no repository is told when it is continued.
pub const CODE_TASK_NOT_LINKED_MESSAGE: &str = "This task is not linked to a repository, so AI cannot continue it. Start a new task from a repository in Code.";

/// `CODE_TASK_REVIEW_AGAIN_REFUSED_MESSAGE`.
pub const CODE_TASK_REVIEW_AGAIN_REFUSED_MESSAGE: &str = "Reviewing a pull request again takes permission to edit its repository - ask a Project Admin for it.";

/// `CODE_TASK_REVIEW_PULL_REQUEST_REFUSED_MESSAGE`.
pub const CODE_TASK_REVIEW_PULL_REQUEST_REFUSED_MESSAGE: &str = "Asking for a production review takes permission to edit the repository - ask a Project Admin for it.";

/// `CODE_TASK_NOT_A_PRODUCTION_REVIEW_MESSAGE`.
pub const CODE_TASK_NOT_A_PRODUCTION_REVIEW_MESSAGE: &str =
    "Only a pull request's production review can be reviewed again.";

/// `CODE_TASK_STOP_REFUSED_MESSAGE`.
pub const CODE_TASK_STOP_REFUSED_MESSAGE: &str =
    "Stopping AI takes permission to edit this task's repository - ask a Project Admin for it.";

/// `CODE_TASK_TRY_AGAIN_ONLY_FAILED_MESSAGE`.
pub const CODE_TASK_TRY_AGAIN_ONLY_FAILED_MESSAGE: &str =
    "Only a turn that failed or was stopped can be tried again.";

/// `CODE_TASK_TRY_AGAIN_NOT_IN_CODE_MESSAGE`.
pub const CODE_TASK_TRY_AGAIN_NOT_IN_CODE_MESSAGE: &str = "This turn was not asked for in Code, so it cannot be asked again. Reply with what you want AI to do instead.";

/// `getRemediationRoundTryAgainRefusal(TooManyTries)`: the Try again bucket is full.
pub const CODE_TASK_TRY_AGAIN_TOO_MANY_MESSAGE: &str = "You have asked OneUptime AI to try again too many times in the last few minutes. Wait a few minutes, then try again.";

/// `CODE_TASK_BRANCH_NAME_REFUSED_MESSAGE`.
pub const CODE_TASK_BRANCH_NAME_REFUSED_MESSAGE: &str =
    "That is not a branch name git takes. Pick a branch from the list.";

/// `CODE_TASK_LIMITS.maxMessageLength` and `maxTitleLength`.
pub(crate) const MAX_MESSAGE_LENGTH: usize = 10_000;
pub(crate) const MAX_TITLE_LENGTH: usize = 120;

/// The lock a task's next turn is made under (`REPLY_LOCK_NAMESPACE`), and how long it lasts.
const TURN_LOCK_NAMESPACE: &str = "CodeTaskRuns.turn";
const TURN_LOCK_TIMEOUT: Duration = Duration::from_millis(15_000);

/// The most turns one stop stops (`MAX_ACTIVE_TURNS_TO_STOP`).
const MAX_ACTIVE_TURNS_TO_STOP: i64 = 20;

/// A run's statuses once it is over (`AIRunStatusHelper.terminalStatuses`).
const TERMINAL_STATUSES: [&str; 5] = ["Completed", "NoFixFound", "Error", "Cancelled", "Stale"];

/// The longest an error message is (`AIRun.errorMessage`, varchar(500)).
const MAX_ERROR_MESSAGE_LENGTH: usize = 500;

/// The Try again bucket (`AutoRemediationRoundRateLimit`, `TryAgain`): presses per person
/// in a fixed window, the window, and the key the count is kept under.
const TRY_AGAIN_LIMIT: u64 = 30;
const TRY_AGAIN_WINDOW_SECONDS: i64 = 15 * 60;
const TRY_AGAIN_KEY_PREFIX: &str = "autoremediationround:rl:try-again:u:";

/// What a statement failed with, as a server error.
fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("Writing a code task failed: {error}"))
}

/// The seconds until the Try again window `now` is in rolls over
/// (`getSecondsUntilWindowEnd`), at least one.
fn seconds_until_window_end(now: DateTime<Utc>) -> i64 {
    let window_ms = TRY_AGAIN_WINDOW_SECONDS * 1000;
    let into_window = now.timestamp_millis().rem_euclid(window_ms);
    ((window_ms - into_window + 999) / 1000).max(1)
}

/// Counts one Try again press of the caller (`AutoRemediationRoundRateLimit.consume`): the
/// seconds to wait when the bucket is full, or None. A caller who names nobody is not
/// counted; a counter that cannot be asked lets the press through, as Node's does.
async fn try_again_wait(state: &CodeTaskApiState, props: &InteractionProps) -> Option<i64> {
    let counters = state.counters.as_ref()?;
    let user = props
        .user_id
        .as_deref()
        .map(|user| user.trim().to_lowercase())
        .filter(|user| user.len() == 36 && Uuid::parse_str(user).is_ok())?;
    let now = Utc::now();
    let window = now
        .timestamp_millis()
        .div_euclid(TRY_AGAIN_WINDOW_SECONDS * 1000);
    let key = format!("{TRY_AGAIN_KEY_PREFIX}{user}:{window}");
    let ttl = Duration::from_secs(u64::try_from(TRY_AGAIN_WINDOW_SECONDS * 2).unwrap_or(1800));
    match counters.increment_with_expiry(&key, ttl).await {
        Ok(count) if count > TRY_AGAIN_LIMIT => {
            ou_security::count_rate_limit_refusal(
                "try-again",
                ou_security::RateLimitGranularity::Fixed,
            );
            if count == TRY_AGAIN_LIMIT + 1 {
                tracing::warn!(
                    user = %user,
                    "refused try-again requests from a user for the rest of this window"
                );
            }
            Some(seconds_until_window_end(now))
        }
        Ok(_) => None,
        Err(error) => {
            ou_security::count_rate_limit_unavailable();
            tracing::warn!(
                error = %error,
                "the try-again rate limit counter is unavailable; allowing the request"
            );
            None
        }
    }
}

/// A change route's caller, a member of the project, and its body - after the Try again
/// limit when `is_try_again`, and while Code is on (Node's `change`) - or the answer to a
/// refusal.
async fn changer(
    state: &CodeTaskApiState,
    headers: HeaderMap,
    path_params: std::collections::HashMap<String, String>,
    raw: &Bytes,
    is_try_again: bool,
) -> Result<(InteractionProps, Uuid, Map<String, Value>), Response> {
    let request_id = request_id_of(&headers);
    let body = body_of(raw);
    let props = caller(state, headers, path_params, &body).await?;
    if is_try_again {
        if let Some(wait) = try_again_wait(state, &props).await {
            let error = DbError::TooManyRequests(CODE_TASK_TRY_AGAIN_TOO_MANY_MESSAGE.to_string());
            let mut refusal = middleware_error_answer(&error, request_id.as_deref());
            refusal.retry_after = Some(wait.to_string());
            return Err(wire(refusal));
        }
    }
    if let Err(error) = state
        .server_products
        .assert_product_is_on(ProductKey::Code)
        .await
    {
        return Err(next_err(&error, &props));
    }
    match assert_authenticated_project_member(&props) {
        Ok(project_id) => {
            if let Err(refused) = props.assert_credential_can_write() {
                return Err(next_err(&refused, &props));
            }
            Ok((props, project_id, body))
        }
        Err(error) => Err(next_err(&error, &props)),
    }
}

/// `CodeTaskRuns.readMessage`: a request or a reply as typed - not empty, not over the limit.
pub(crate) fn read_message(raw: Option<&Value>) -> Result<String, DbError> {
    let message = raw
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|message| !message.is_empty())
        .ok_or_else(|| DbError::BadData("Write what you want AI to do.".to_string()))?;
    if utf16_len(message) > MAX_MESSAGE_LENGTH {
        return Err(DbError::BadData(format!(
            "A request can be at most {MAX_MESSAGE_LENGTH} characters long. Add long text as a note instead."
        )));
    }
    Ok(message.to_string())
}

/// `CodeTaskBranchName.read`: the branch a request starts from - none when it names none.
fn read_branch(raw: Option<&Value>) -> Result<Option<String>, DbError> {
    let name = match raw {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(name)) => js_trim(name),
        Some(_) => {
            return Err(DbError::BadData(
                CODE_TASK_BRANCH_NAME_REFUSED_MESSAGE.to_string(),
            ))
        }
    };
    if name.is_empty() {
        return Ok(None);
    }
    if !is_valid_branch_name(name) {
        return Err(DbError::BadData(
            CODE_TASK_BRANCH_NAME_REFUSED_MESSAGE.to_string(),
        ));
    }
    Ok(Some(name.to_string()))
}

/// `CodeTaskTitle.fromMessage`: the first line of the request, without heading marks and
/// extra spaces, cut at a word near the limit.
pub(crate) fn title_from_message(message: &str) -> String {
    let first_line = message
        .split('\n')
        .find(|line| !js_trim(line).is_empty())
        .unwrap_or_default();
    let mut title = js_trim(first_line);
    while let Some(rest) = title.strip_prefix('#').or_else(|| title.strip_prefix('>')) {
        title = rest.trim_start_matches(is_js_space);
    }
    let title = title
        .split(is_js_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if utf16_len(&title) <= MAX_TITLE_LENGTH {
        return title;
    }
    let cut = utf16_prefix(&title, MAX_TITLE_LENGTH - 1);
    let kept = match cut.rfind(' ') {
        Some(last_space) if utf16_len(&cut[..last_space]) > MAX_TITLE_LENGTH / 2 => {
            &cut[..last_space]
        }
        _ => cut,
    };
    format!("{}…", kept.trim_end_matches(is_js_space))
}

/// A turn's facts that decide what comes next (`getLatestTurn`'s select).
#[derive(Debug, Clone)]
struct Latest {
    id: Uuid,
    status: Option<String>,
    needs_user_input: Option<bool>,
    code_fix_task_type: Option<String>,
    next_attempt_at: Option<DateTime<Utc>>,
    task_context: Option<Value>,
}

impl Latest {
    fn of_task(task: &Turn) -> Self {
        Self {
            id: task.id,
            status: task.status.clone(),
            needs_user_input: task.needs_user_input,
            code_fix_task_type: task.code_fix_task_type.clone(),
            next_attempt_at: task.next_attempt_at,
            task_context: task.task_context.clone(),
        }
    }

    fn state(&self) -> &'static str {
        state_of(self.status.as_deref(), self.needs_user_input)
    }
}

/// What a new turn is: who asked, in which repository, of which task, and what.
struct NewTurn<'a> {
    user_id: Option<Uuid>,
    repository_id: Uuid,
    task_id: Option<Uuid>,
    request: Value,
    title: Option<&'a str>,
    /// The AI insight the person asked from, when they did.
    ai_insight_id: Option<Uuid>,
    /// What else it is about and carries.
    links: TurnLinks,
}

/// What a task OneUptime starts for one of its merged fixes carries beside its request
/// (`CodeTaskRuns.start`'s subject links, `carries`, `regressionFollowUp` and `gitRevert`): the
/// records it is about, the incidents and alerts it carries beside those its context names, and
/// what its task context keeps for whoever reads the run.
#[derive(Debug, Clone, Default)]
pub(crate) struct TurnLinks {
    /// The exception it is about.
    pub(crate) telemetry_exception_id: Option<Uuid>,
    /// The incident it is about.
    pub(crate) incident_id: Option<Uuid>,
    /// The alert it is about.
    pub(crate) alert_id: Option<Uuid>,
    /// The Data Security issue it is about.
    pub(crate) data_security_issue_id: Option<Uuid>,
    /// The security case it is about, when a security playbook started it (`triggeredBySecurityCaseId`).
    pub(crate) security_case_id: Option<Uuid>,
    /// The LLM provider it is written with, when one was picked for it (an AI rule's). With none,
    /// a later turn has its task's, and a task the project's own.
    pub(crate) llm_provider_id: Option<Uuid>,
    /// The fix of OneUptime AI's it was asked from, when a person asked for a step of the fix
    /// to be made in the code that declares what it changes
    /// (`triggeredByAutoRemediationSuggestionId`): the fix's card reads it, and the run is read
    /// where the fix's record is.
    pub(crate) auto_remediation_suggestion_id: Option<Uuid>,
    /// The incidents it carries, as the lists keep them: UUIDs in lower case.
    pub(crate) carried_incident_ids: Vec<String>,
    /// The alerts it carries, as the lists keep them.
    pub(crate) carried_alert_ids: Vec<String>,
    /// Kept in its task context beside the request.
    pub(crate) task_context: Map<String, Value>,
}

impl TurnLinks {
    /// Of a task that AI rules start: the LLM provider they pick, and the rules themselves, whose
    /// notes its agent reads.
    pub(crate) fn of_rules(llm_provider_id: Option<Uuid>, rule_ids: &[Uuid]) -> Self {
        let mut task_context = Map::new();
        name_rules(&mut task_context, rule_ids);
        Self {
            llm_provider_id,
            task_context,
            ..Self::default()
        }
    }
}

/// `ids` and then each of `more` it does not hold, each once.
fn joined_ids(ids: &[String], more: Vec<String>) -> Vec<String> {
    let mut joined: Vec<String> = Vec::with_capacity(ids.len() + more.len());
    for id in ids.iter().cloned().chain(more) {
        if !joined.contains(&id) {
            joined.push(id);
        }
    }
    joined
}

/// What makes a task's turns (`CodeTaskRuns`): the project's runs, written as the server.
struct TaskRuns<'a> {
    state: &'a CodeTaskApiState,
    project_id: Uuid,
}

impl TaskRuns<'_> {
    /// `getLatestTurn`: the task's newest reply, or the task itself.
    async fn latest_turn(&self, task: &Turn) -> Result<Latest, DbError> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT \"_id\", \"status\", \"needsUserInput\", \"codeFixTaskType\", \
             \"nextAttemptAt\", \"taskContext\" FROM \"AIRun\" WHERE \"projectId\" = $1 AND \
             \"runType\" = '{CODE_FIX}' AND \"codeTaskId\" = $2 AND \"deletedAt\" IS NULL \
             ORDER BY \"createdAt\" DESC, \"_id\" DESC LIMIT 1"
        )))
        .bind(self.project_id)
        .bind(task.id)
        .fetch_optional(&self.state.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(Latest::of_task(task));
        };
        Ok(Latest {
            id: row.try_get("_id").map_err(failed)?,
            status: row.try_get("status").map_err(failed)?,
            needs_user_input: row.try_get("needsUserInput").map_err(failed)?,
            code_fix_task_type: row.try_get("codeFixTaskType").map_err(failed)?,
            next_attempt_at: row.try_get("nextAttemptAt").map_err(failed)?,
            task_context: row.try_get("taskContext").map_err(failed)?,
        })
    }

    /// Adds what a reply carries to its task (`addCarriedRecords`): appended in one statement,
    /// only those the task does not carry yet.
    async fn carry_on_task(
        &self,
        task_id: Uuid,
        incidents: &[String],
        alerts: &[String],
    ) -> Result<(), DbError> {
        if incidents.is_empty() && alerts.is_empty() {
            return Ok(());
        }
        let row = sqlx::query(
            "SELECT \"carriedIncidentIds\", \"carriedAlertIds\" FROM \"AIRun\" WHERE \"_id\" = $1 \
             AND \"deletedAt\" IS NULL",
        )
        .bind(task_id)
        .fetch_optional(&self.state.pool)
        .await
        .map_err(failed)?;
        // A reply to no task is refused by its caller; it carries its own.
        let Some(row) = row else {
            return Ok(());
        };
        let held = |key: &str| -> Vec<String> {
            row.try_get::<Option<Value>, _>(key)
                .ok()
                .flatten()
                .and_then(|value| value.as_array().cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .map(|id| id.trim().to_lowercase())
                .collect()
        };
        let (held_incidents, held_alerts) = (held("carriedIncidentIds"), held("carriedAlertIds"));
        let new_incidents: Vec<&String> = incidents
            .iter()
            .filter(|id| !held_incidents.contains(id))
            .collect();
        let new_alerts: Vec<&String> = alerts
            .iter()
            .filter(|id| !held_alerts.contains(id))
            .collect();
        let mut sets = Vec::new();
        if !new_incidents.is_empty() {
            sets.push(
                "\"carriedIncidentIds\" = COALESCE(\"carriedIncidentIds\", CAST('[]' AS jsonb)) || CAST($2 AS jsonb)",
            );
        }
        if !new_alerts.is_empty() {
            sets.push(
                "\"carriedAlertIds\" = COALESCE(\"carriedAlertIds\", CAST('[]' AS jsonb)) || CAST($3 AS jsonb)",
            );
        }
        if sets.is_empty() {
            return Ok(());
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE \"AIRun\" SET {} WHERE \"_id\" = $1",
            sets.join(", ")
        )))
        .bind(task_id)
        .bind(SqlJson(json!(new_incidents)))
        .bind(SqlJson(json!(new_alerts)))
        .execute(&self.state.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Writes a turn (`newTurn` and `AIRunService.create`'s hooks): a queued `CodeRequest` run
    /// in the repository, carrying the incidents and alerts its context names. A task's first
    /// turn is numbered with the project's next task number; a later one that picks no LLM
    /// provider runs on the one of the first.
    async fn create(&self, turn: NewTurn<'_>) -> Result<Uuid, DbError> {
        let context: Vec<Value> = turn
            .request
            .get("context")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let (named_incidents, named_alerts) = carried_records(&context);
        let incidents = joined_ids(&turn.links.carried_incident_ids, named_incidents);
        let alerts = joined_ids(&turn.links.carried_alert_ids, named_alerts);
        let task_number = match turn.task_id {
            Some(task_id) => {
                self.carry_on_task(task_id, &incidents, &alerts).await?;
                None
            }
            None => next_task_number(&self.state.pool, self.project_id).await,
        };
        let id = Uuid::new_v4();
        let list = |ids: &[String]| (!ids.is_empty()).then(|| SqlJson(json!(ids)));
        let mut task_context = turn.links.task_context;
        task_context.insert("request".to_string(), turn.request);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO \"AIRun\" (\"_id\", \"version\", \"projectId\", \"runType\", \
             \"codeFixTaskType\", \"status\", \"userId\", \"codeRepositoryId\", \"codeTaskId\", \
             \"taskContext\", \"title\", \"taskNumber\", \"carriedIncidentIds\", \
             \"carriedAlertIds\", \"triggeredByAiInsightId\", \"triggeredByTelemetryExceptionId\", \
             \"triggeredByIncidentId\", \"triggeredByAlertId\", \"triggeredByDataSecurityIssueId\", \
             \"triggeredByAutoRemediationSuggestionId\", \"llmProviderId\", \"triggeredBySecurityCaseId\", \
             \"createdAt\", \"updatedAt\", \"createdByActorType\") \
             VALUES ($1, 1, $2, '{CODE_FIX}', 'CodeRequest', 'Queued', $3, $4, $5, $6, $7, $8, $9, $10, \
             $11, $12, $13, $14, $15, $16, COALESCE($17, (SELECT task.\"llmProviderId\" FROM \
             \"AIRun\" task WHERE task.\"_id\" = $5 AND task.\"projectId\" = $2)), $18, now(), \
             now(), 'System')"
        )))
        .bind(id)
        .bind(self.project_id)
        .bind(turn.user_id)
        .bind(turn.repository_id)
        .bind(turn.task_id)
        .bind(SqlJson(Value::Object(task_context)))
        .bind(turn.title.map(|title| utf16_prefix(title, 500).to_string()))
        .bind(task_number)
        .bind(list(&incidents))
        .bind(list(&alerts))
        .bind(turn.ai_insight_id)
        .bind(turn.links.telemetry_exception_id)
        .bind(turn.links.incident_id)
        .bind(turn.links.alert_id)
        .bind(turn.links.data_security_issue_id)
        .bind(turn.links.auto_remediation_suggestion_id)
        .bind(turn.links.llm_provider_id)
        .bind(turn.links.security_case_id)
        .execute(&self.state.pool)
        .await
        .map_err(failed)?;
        Ok(id)
    }

    /// `addTurn`: the task's next turn, made by `create_turn` while the task is held - only
    /// once its latest turn is no longer working, and once for two asked the same moment.
    async fn add_request_turn(
        &self,
        task: &Turn,
        user_id: Option<Uuid>,
        request: Value,
    ) -> Result<Uuid, DbError> {
        let Some(repository_id) = task.code_repository_id else {
            return Err(DbError::BadData(CODE_TASK_NOT_LINKED_MESSAGE.to_string()));
        };
        if CodeFixTaskType::is_production_review(task.code_fix_task_type.as_deref()) {
            return Err(DbError::BadData(
                CODE_TASK_PRODUCTION_REVIEW_REPLY_MESSAGE.to_string(),
            ));
        }
        let lock = self.lock_task(task.id).await;
        let made = async {
            let latest = self.latest_turn(task).await?;
            if latest.state() == "Working" {
                return Err(DbError::BadData(CODE_TASK_BUSY_MESSAGE.to_string()));
            }
            self.create(NewTurn {
                user_id,
                repository_id,
                task_id: Some(task.id),
                request,
                title: None,
                ai_insight_id: None,
                links: TurnLinks::default(),
            })
            .await
        }
        .await;
        self.unlock_task(lock).await;
        made
    }

    /// The fix's failed or stopped turn `turn_id`, asked again while the task is held
    /// (`CodeTaskFixRetry.createTurn` under `addTurn`).
    async fn ask_fix_again(
        &self,
        task: &Turn,
        user_id: Option<Uuid>,
        turn_id: Uuid,
    ) -> Result<Uuid, DbError> {
        let lock = self.lock_task(task.id).await;
        let made = async {
            if self.latest_turn(task).await?.state() == "Working" {
                return Err(DbError::BadData(CODE_TASK_BUSY_MESSAGE.to_string()));
            }
            fix_retry::create_turn(&self.state.pool, self.project_id, user_id, task, turn_id).await
        }
        .await;
        self.unlock_task(lock).await;
        made
    }

    /// The task's lock, or None when it cannot be had (Valkey unreachable, or held past its
    /// wait): the turn is then checked and written without it, as Node's is.
    async fn lock_task(&self, task_id: Uuid) -> Option<HeldLock> {
        let mut request = LockRequest::new(TURN_LOCK_NAMESPACE, task_id.to_string());
        request.lock_timeout = Some(TURN_LOCK_TIMEOUT);
        match self.state.locks.lock(request).await {
            Ok(lock) => Some(lock),
            Err(error) => {
                tracing::error!(
                    task_id = %task_id,
                    error = %error,
                    "could not lock a code task for a new turn; going ahead without the lock"
                );
                None
            }
        }
    }

    async fn unlock_task(&self, lock: Option<HeldLock>) {
        if let Some(lock) = lock {
            if let Err(error) = self.state.locks.release(&lock).await {
                tracing::error!(error = %error, "could not release a code task's lock");
            }
        }
    }

    /// `CodeTaskRuns.retry`: what the latest turn asked, asked again when it failed or was
    /// stopped - a new turn, so the conversation keeps the failed one. A latest turn that
    /// waits to be tried again by itself is started now instead. The run answered.
    async fn retry(&self, task: &Turn, user_id: Option<Uuid>) -> Result<Uuid, DbError> {
        let latest = self.latest_turn(task).await?;
        if latest.status.as_deref() == Some("Queued")
            && latest.next_attempt_at.is_some_and(|at| at > Utc::now())
        {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE \"AIRun\" SET \"nextAttemptAt\" = now(), \"version\" = \"version\" + 1, \
                 \"updatedAt\" = now() WHERE \"_id\" = $1 AND \"projectId\" = $2 AND \"status\" = \
                 'Queued' AND \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL"
            )))
            .bind(latest.id)
            .bind(self.project_id)
            .execute(&self.state.pool)
            .await
            .map_err(failed)?;
            return Ok(latest.id);
        }
        if !matches!(latest.state(), "Failed" | "Stopped") {
            return Err(DbError::BadData(
                CODE_TASK_TRY_AGAIN_ONLY_FAILED_MESSAGE.to_string(),
            ));
        }
        let recipe = latest.code_fix_task_type.as_deref();
        if CodeFixTaskType::is_fix_asked_again(recipe)
            && !CodeFixTaskType::is_production_review(task.code_fix_task_type.as_deref())
        {
            return self.ask_fix_again(task, user_id, latest.id).await;
        }
        let request = CodeFixTaskType::is_code_request(recipe)
            .then(|| read_request(latest.task_context.as_ref()))
            .flatten()
            .ok_or_else(|| DbError::BadData(CODE_TASK_TRY_AGAIN_NOT_IN_CODE_MESSAGE.to_string()))?;
        // The same words and context; the branch the task starts from stays on its first turn.
        self.add_request_turn(
            task,
            user_id,
            json!({ "message": request.message, "context": request.context }),
        )
        .await
    }

    /// `CodeTaskRuns.stop`: the task's turns queued or at work, stopped - a queued one never
    /// starts, a running one finds out at its next model call. How many were stopped.
    async fn stop(&self, task: &Turn, stopped_by: &str) -> Result<i64, DbError> {
        let terminal: Vec<String> = TERMINAL_STATUSES.iter().map(|s| s.to_string()).collect();
        let mut active: Vec<(Uuid, String)> = Vec::new();
        let task_row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT \"_id\", \"status\" FROM \"AIRun\" WHERE \"_id\" = $1 AND \"projectId\" = $2 \
             AND \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND NOT (\"status\" = \
             ANY($3::text[]))"
        )))
        .bind(task.id)
        .bind(self.project_id)
        .bind(&terminal)
        .fetch_optional(&self.state.pool)
        .await
        .map_err(failed)?;
        let replies = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT \"_id\", \"status\" FROM \"AIRun\" WHERE \"projectId\" = $1 AND \"runType\" = \
             '{CODE_FIX}' AND \"codeTaskId\" = $2 AND \"deletedAt\" IS NULL AND NOT (\"status\" = \
             ANY($3::text[])) LIMIT {MAX_ACTIVE_TURNS_TO_STOP}"
        )))
        .bind(self.project_id)
        .bind(task.id)
        .bind(&terminal)
        .fetch_all(&self.state.pool)
        .await
        .map_err(failed)?;
        for row in task_row.iter().chain(replies.iter()) {
            let id: Uuid = row.try_get("_id").map_err(failed)?;
            let status: Option<String> = row.try_get("status").map_err(failed)?;
            if let Some(status) = status {
                active.push((id, status));
            }
        }
        let message = if stopped_by.is_empty() {
            "Stopped.".to_string()
        } else {
            let message = format!("Stopped by {stopped_by}.");
            utf16_prefix(&message, MAX_ERROR_MESSAGE_LENGTH).to_string()
        };
        let mut stopped = 0;
        for (id, from_status) in active {
            // One conditional UPDATE (`attemptStatusTransition`): a turn that moved on since
            // it was read is left as it is.
            let done = sqlx::query(
                "UPDATE \"AIRun\" SET \"status\" = 'Cancelled', \"completedAt\" = now(), \
                 \"errorMessage\" = $3, \"version\" = \"version\" + 1, \"updatedAt\" = now() \
                 WHERE \"_id\" = $1 AND \"status\" = $2 AND \"deletedAt\" IS NULL",
            )
            .bind(id)
            .bind(&from_status)
            .bind(&message)
            .execute(&self.state.pool)
            .await
            .map_err(failed)?;
            if let (Some(live), true) = (&self.state.live, done.rows_affected() > 0) {
                // Everyone else with the task open sees it stopped now.
                live.announce_turn(self.project_id, id, Some(task.id)).await;
            }
            stopped += i64::try_from(done.rows_affected()).unwrap_or(0);
        }
        Ok(stopped)
    }
}

/// A task a path outside Code starts as the fix of a problem (`CodeTaskRuns.start`'s data).
pub(crate) struct StartedTask<'a> {
    /// Who asked.
    pub(crate) user_id: Option<Uuid>,
    /// The repository it works in.
    pub(crate) repository_id: Uuid,
    /// What AI is asked, as [`read_message`] reads it.
    pub(crate) message: &'a str,
    /// The context it carries, built as the person may read it.
    pub(crate) context: Vec<Value>,
    /// The AI insight the person asked from, when they did.
    pub(crate) ai_insight_id: Option<Uuid>,
    /// The problems it is a fix of that no column of it names (`holdsTo`).
    pub(crate) holds_to: &'a [Problem],
    /// The branch it starts from, when it is not the repository's main branch.
    pub(crate) base_branch: Option<&'a str>,
    /// What else it is about and carries, when OneUptime starts it for a merged fix.
    pub(crate) links: TurnLinks,
}

/// `CodeTaskRuns.start`: a new task - its first turn - written only while no fix of a problem it
/// is a fix of is on its way (`CodeFixOnItsWay.createHeldTo`): those it holds to, and the insight
/// it was asked from. Decided under the project's lock of fixes, kept until the run is written,
/// so of two asked at the same moment one starts. Its id.
pub(crate) async fn start_task(
    state: &CodeTaskApiState,
    project_id: Uuid,
    started: StartedTask<'_>,
) -> Result<Uuid, DbError> {
    let mut problems = started.holds_to.to_vec();
    problems.extend(
        RunFacts {
            code_fix_task_type: Some(CodeFixTaskType::CodeRequest.as_str()),
            ai_insight_id: started.ai_insight_id,
            telemetry_exception_id: started.links.telemetry_exception_id,
            incident_id: started.links.incident_id,
            alert_id: started.links.alert_id,
            ..RunFacts::default()
        }
        .problems(),
    );
    let held = match problems.is_empty() {
        true => None,
        false => Some(FixesOnTheirWay::hold(&state.pool, project_id).await?),
    };
    if let Some(held) = &held {
        for problem in &problems {
            held.refuse_second_of(problem, false).await?;
        }
    }
    let title = title_from_message(started.message);
    let mut request = json!({ "message": started.message, "context": started.context });
    if let (Some(branch), Some(object)) = (started.base_branch, request.as_object_mut()) {
        object.insert("baseBranch".to_string(), json!(branch));
    }
    let created = TaskRuns { state, project_id }
        .create(NewTurn {
            user_id: started.user_id,
            repository_id: started.repository_id,
            task_id: None,
            request,
            title: Some(&title),
            ai_insight_id: started.ai_insight_id,
            links: started.links,
        })
        .await;
    // Written, or refused: the next fix asked in the project is decided now.
    drop(held);
    created
}

/// The caller's id, as turns name who asked.
fn user_of(props: &InteractionProps) -> Option<Uuid> {
    props
        .user_id
        .as_deref()
        .and_then(|user| Uuid::parse_str(user.trim()).ok())
}

/// Refused unless AI can work in `repository` for the caller now (`CodeTaskGate.assertCanStart`).
pub(crate) async fn assert_can_start(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    repository: &Repository,
) -> Result<(), DbError> {
    let can_ask = state
        .access(props, project_id)
        .can_ask(repository.id)
        .await?;
    match state
        .gate()
        .blocker(props, project_id, Some(repository), can_ask)
        .await
    {
        Some(blocker) => Err(blocker.to_error()),
        None => Ok(()),
    }
}

/// `getTaskTheCallerMayContinue`: the task, when the caller may read it, ask in its
/// repository, and AI can work there now.
async fn task_the_caller_may_continue(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    raw_task_id: &str,
) -> Result<Turn, DbError> {
    let (task, repository) = readable_task(state, props, project_id, raw_task_id).await?;
    let Some(repository) = repository else {
        return Err(DbError::BadData(CODE_TASK_NOT_LINKED_MESSAGE.to_string()));
    };
    assert_can_start(state, props, project_id, &repository).await?;
    Ok(task)
}

/// `readContext`: the context a request carries, built under the caller's permissions.
async fn read_context(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    raw: Option<&Value>,
) -> Result<Vec<Value>, DbError> {
    let inputs = read_list(raw)?;
    ContextBuilder {
        db: &state.db,
        props,
        project_id,
        telemetry: state.telemetry.as_deref(),
        source_maps: Some(state.pool()),
    }
    .build(&inputs)
    .await
}

/// A task in Code another page starts for `props` in the repository `repository_id`, asking
/// `message` (`CodeTaskRuns.start`, after `CodeTaskAccess.getReadableRepository` and
/// `CodeTaskGate.assertCanStart`): the task's id, and the repository's full name.
pub(crate) async fn start_for(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    repository_id: Uuid,
    message: &str,
) -> Result<(Uuid, String), DbError> {
    start_for_with_links(
        state,
        props,
        project_id,
        repository_id,
        message,
        TurnLinks::default(),
    )
    .await
}

/// Like [`start_for`], linking the created task to a Data Security issue
/// (`triggeredByDataSecurityIssueId`, Node's `DataSecurityCodeTask.requestFix`).
pub(crate) async fn start_for_data_security_issue(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    repository_id: Uuid,
    issue_id: Uuid,
    message: &str,
    triggered_by_security_case_id: Option<Uuid>,
) -> Result<(Uuid, String), DbError> {
    start_for_with_links(
        state,
        props,
        project_id,
        repository_id,
        message,
        TurnLinks {
            data_security_issue_id: Some(issue_id),
            security_case_id: triggered_by_security_case_id,
            ..TurnLinks::default()
        },
    )
    .await
}

async fn start_for_with_links(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    repository_id: Uuid,
    message: &str,
    links: TurnLinks,
) -> Result<(Uuid, String), DbError> {
    let repository = state
        .access(props, project_id)
        .get_readable_repository(repository_id)
        .await?;
    assert_can_start(state, props, project_id, &repository).await?;
    // Held to what a typed request is: not empty, not over the limit (`readMessage`).
    let message = read_message(Some(&Value::String(message.to_string())))?;
    let title = title_from_message(&message);
    let runs = TaskRuns { state, project_id };
    let task_id = runs
        .create(NewTurn {
            user_id: user_of(props),
            repository_id: repository.id,
            task_id: None,
            request: json!({ "message": message, "context": [] }),
            title: Some(&title),
            ai_insight_id: None,
            links,
        })
        .await?;
    let full_name = ou_code_host::declared_code::repository_full_name(
        repository.name.as_deref().unwrap_or_default(),
        repository.organization_name.as_deref().unwrap_or_default(),
        repository.repository_name.as_deref().unwrap_or_default(),
    );
    Ok((task_id, full_name))
}

/// Starts a `FixSensitiveDataInTelemetry` or `FixInfrastructureCode` code-fix run for `props`
/// in `repository_id` (`TelemetryLeakFix.start` / `DataSecurityCodeTask.requestGroupFix` ->
/// `CodeTaskAccess.getReadableRepository`, `CodeTaskGate.assertCanStart`,
/// `SubjectCodeFixRun.enqueueSubjectCodeFixRun`): returns the queued run's id and the
/// repository's full name. Supports `props.is_root` for automated proposals and playbooks. Its
/// context names the AI `rules` that proposed it, whose notes its agent reads.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn enqueue_data_security_subject_fix(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    repository_id: Uuid,
    task_type: CodeFixTaskType,
    mut task_context: Map<String, Value>,
    rules: &StartedByRules,
    triggered_by_security_case_id: Option<Uuid>,
) -> Result<(Uuid, String), DbError> {
    name_rules(&mut task_context, &rules.rule_ids);
    let repository = state
        .access(props, project_id)
        .get_readable_repository(repository_id)
        .await?;
    assert_can_start(state, props, project_id, &repository).await?;
    let run_id = crate::code_fix::subject_run::enqueue(
        state.db(),
        state.pool(),
        crate::code_fix::subject_run::SubjectRun {
            project_id,
            task_type: Some(task_type),
            incident_id: None,
            alert_id: None,
            security_case_id: triggered_by_security_case_id,
            user_id: user_of(props),
            task_context,
            llm_provider_id: rules.llm_provider_id,
            code_repository_id: Some(repository.id),
        },
    )
    .await?;
    let full_name = ou_code_host::declared_code::repository_full_name(
        repository.name.as_deref().unwrap_or_default(),
        repository.organization_name.as_deref().unwrap_or_default(),
        repository.repository_name.as_deref().unwrap_or_default(),
    );
    Ok((run_id, full_name))
}

/// Inputs for [`CodeTaskApiState::start_task_with_context`], used by callers such as postmortem
/// action items that attach a record snapshot and notes to a Code task.
#[derive(Debug, Clone)]
pub struct StartTaskWithContext<'a> {
    /// Prompt text for the Code agent.
    pub message: &'a str,
    /// Optional explicit task title (defaults to [`title_from_message`]).
    pub title: Option<&'a str>,
    /// Records snapshotted via `CodeTaskContextBuilder` under the caller's permissions.
    pub records: &'a [(&'static str, Uuid)],
    /// Plain-text notes appended to the request's `context` array.
    pub notes: &'a [&'a str],
    /// Optional `triggeredByIncidentId` link (also carried in `carriedIncidentIds`).
    pub incident_id: Option<Uuid>,
    /// When true, enforces the shared `CodeTaskGate` (`assert_can_start`).
    pub enforce_gate: bool,
    /// Extra metadata merged into `AIRun.taskContext` alongside `request`.
    pub extra_task_context: Map<String, Value>,
}

/// Starts a task in Code with structured `ContextBuilder` snapshots + notes, enforcing
/// `ProductKey::Code` and (when requested) the shared `CodeTaskGate`.
pub(crate) async fn start_with_context(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    repository_id: Uuid,
    request: StartTaskWithContext<'_>,
) -> Result<(Uuid, String), DbError> {
    state
        .server_products
        .assert_product_is_on(ProductKey::Code)
        .await?;
    let repository = state
        .access(props, project_id)
        .get_readable_repository(repository_id)
        .await?;
    if request.enforce_gate {
        assert_can_start(state, props, project_id, &repository).await?;
    }
    let message = read_message(Some(&Value::String(request.message.to_string())))?;
    let mut inputs: Vec<ContextInput> = request
        .records
        .iter()
        .map(|(kind, id)| ContextInput::Record { kind, id: *id })
        .collect();
    for note in request.notes {
        let trimmed = note.trim();
        if !trimmed.is_empty() {
            inputs.push(ContextInput::Note {
                text: trimmed.to_string(),
            });
        }
    }
    let context = if inputs.is_empty() {
        Vec::new()
    } else {
        ContextBuilder {
            db: &state.db,
            props,
            project_id,
            telemetry: state.telemetry.as_deref(),
            source_maps: Some(state.pool()),
        }
        .build(&inputs)
        .await?
    };
    let derived_title = title_from_message(&message);
    let title = request
        .title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&derived_title);
    let links = TurnLinks {
        incident_id: request.incident_id,
        carried_incident_ids: request
            .incident_id
            .map(|id| vec![id.to_string()])
            .unwrap_or_default(),
        task_context: request.extra_task_context,
        ..TurnLinks::default()
    };
    let runs = TaskRuns { state, project_id };
    let task_id = runs
        .create(NewTurn {
            user_id: user_of(props),
            repository_id: repository.id,
            task_id: None,
            request: json!({ "message": message, "context": context }),
            title: Some(title),
            ai_insight_id: None,
            links,
        })
        .await?;
    Ok((task_id, repository.name.unwrap_or_default()))
}

/// A task an agent asks to start over MCP (`start_code_task`), its repository read as the
/// agent may read it and held to what asking in Code is held to, and the incident and alert it
/// names read as the agent may read them: ready to start once the agent's own checks pass
/// (Node's `handleStartCodeTask`, before `CodeTaskRuns.start`).
#[derive(Debug, Clone)]
pub struct PreparedTask {
    repository: Repository,
    context: Vec<Value>,
}

impl PreparedTask {
    /// The repository the task is asked in.
    pub fn repository_id(&self) -> Uuid {
        self.repository.id
    }

    /// The repository's name in OneUptime, when it has one.
    pub fn repository_name(&self) -> Option<&str> {
        self.repository.name.as_deref()
    }
}

/// An agent's task started: its id, its title, and its status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTaskStarted {
    pub task_id: Uuid,
    pub title: String,
    /// `Queued`: a Runner takes it next.
    pub status: &'static str,
    /// The branch it starts from, when it is not the repository's main branch.
    pub base_branch: Option<String>,
}

/// `CodeTaskRuns.readMessage`: what an agent asks AI to do, trimmed, not empty, not over the
/// limit.
pub fn read_task_message(raw: Option<&Value>) -> Result<String, DbError> {
    read_message(raw)
}

/// `CodeTaskBranchName.read`: the branch an agent asks the task to start from - none when it
/// names none.
pub fn read_task_branch(raw: Option<&Value>) -> Result<Option<String>, DbError> {
    read_branch(raw)
}

/// The task `props` asks for in the repository `repository_id`, about the records `records`
/// names: the repository as they may read it, refused unless AI can work in it for them now
/// (`CodeTaskAccess.getReadableRepository`, `canAskInRepository`, `CodeTaskGate.assertCanStart`),
/// and each record read into the task's context as they may read it
/// (`CodeTaskContextBuilder.build`).
pub(crate) async fn prepare_for_agent(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    repository_id: Uuid,
    records: &[(&'static str, Uuid)],
) -> Result<PreparedTask, DbError> {
    let repository = state
        .access(props, project_id)
        .get_readable_repository(repository_id)
        .await?;
    assert_can_start(state, props, project_id, &repository).await?;
    let inputs: Vec<ContextInput> = records
        .iter()
        .map(|(kind, id)| ContextInput::Record { kind, id: *id })
        .collect();
    let context = if inputs.is_empty() {
        Vec::new()
    } else {
        ContextBuilder {
            db: &state.db,
            props,
            project_id,
            telemetry: state.telemetry.as_deref(),
            source_maps: Some(state.pool()),
        }
        .build(&inputs)
        .await?
    };
    Ok(PreparedTask {
        repository,
        context,
    })
}

/// Starts `prepared`, asking `message`, from `picked_branch` when it is not the repository's
/// main branch, on behalf of the insight `insight` when the agent named one it may read
/// (`CodeTaskRuns.start`, [`start_task`]): a queued turn, with the records its context names
/// carried - refused while a fix of that insight is on its way.
pub(crate) async fn start_prepared(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    prepared: PreparedTask,
    message: &str,
    picked_branch: Option<String>,
    insight: Option<Uuid>,
) -> Result<AgentTaskStarted, DbError> {
    // Node's agent names a branch without asking the Git server for it: the Runner says when it
    // is not there.
    let base_branch = picked_branch
        .filter(|branch| Some(branch) != prepared.repository.main_branch_name.as_ref());
    let task_id = start_task(
        state,
        project_id,
        StartedTask {
            user_id: user_of(props),
            repository_id: prepared.repository.id,
            message,
            context: prepared.context,
            ai_insight_id: insight,
            holds_to: &[],
            base_branch: base_branch.as_deref(),
            links: TurnLinks::default(),
        },
    )
    .await?;
    let title = title_from_message(message);
    Ok(AgentTaskStarted {
        task_id,
        title: utf16_prefix(&title, 500).to_string(),
        status: "Queued",
        base_branch,
    })
}

/// `POST /code-task/create` (`createTask`): ask AI something in a repository - a new task.
pub(crate) async fn create(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = std::collections::HashMap::new();
    let (props, project_id, body) = match changer(&state, headers, params, &raw, false).await {
        Ok(changer) => changer,
        Err(refusal) => return refusal,
    };
    let result = async {
        let repository_id = read_id(body.get("repositoryId"), "repository")?;
        let repository = state
            .access(&props, project_id)
            .get_readable_repository(repository_id)
            .await?;
        assert_can_start(&state, &props, project_id, &repository).await?;
        let message = read_message(body.get("message"))?;
        let picked_branch = read_branch(body.get("branch"))?;
        let context = read_context(&state, &props, project_id, body.get("context")).await?;
        // The branch the task starts from, when the person picked one other than the main
        // branch: it must be on the repository's Git server now, or the Runner would start from
        // another.
        let base_branch =
            picked_branch.filter(|branch| Some(branch) != repository.main_branch_name.as_ref());
        if let Some(branch) = &base_branch {
            assert_branch_exists(&state, project_id, &repository, branch).await?;
        }
        let mut request = json!({ "message": message, "context": context });
        if let (Some(branch), Some(object)) = (&base_branch, request.as_object_mut()) {
            object.insert("baseBranch".to_string(), json!(branch));
        }
        let title = title_from_message(&message);
        let runs = TaskRuns {
            state: &state,
            project_id,
        };
        let task_id = runs
            .create(NewTurn {
                user_id: user_of(&props),
                repository_id: repository.id,
                task_id: None,
                request,
                title: Some(&title),
                ai_insight_id: None,
                links: TurnLinks::default(),
            })
            .await?;
        Ok(json!({ "taskId": task_id.to_string() }))
    }
    .await;
    answer(result, &props)
}

/// `POST /code-task/reply/:taskId` (`replyToTask`): the AI continues the task, on the same
/// branch.
pub(crate) async fn reply(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("taskId", &task_id);
    let (props, project_id, body) = match changer(&state, headers, params, &raw, false).await {
        Ok(changer) => changer,
        Err(refusal) => return refusal,
    };
    let result = async {
        let task = task_the_caller_may_continue(&state, &props, project_id, &task_id).await?;
        let message = read_message(body.get("message"))?;
        let context = read_context(&state, &props, project_id, body.get("context")).await?;
        let run_id = TaskRuns {
            state: &state,
            project_id,
        }
        .add_request_turn(
            &task,
            user_of(&props),
            json!({ "message": message, "context": context }),
        )
        .await?;
        Ok(json!({ "taskId": task.id.to_string(), "runId": run_id.to_string() }))
    }
    .await;
    answer(result, &props)
}

/// `POST /code-task/retry/:taskId` (`retryTask`).
pub(crate) async fn retry(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("taskId", &task_id);
    let (props, project_id, _) = match changer(&state, headers, params, &raw, true).await {
        Ok(changer) => changer,
        Err(refusal) => return refusal,
    };
    let result = async {
        let task = task_the_caller_may_continue(&state, &props, project_id, &task_id).await?;
        let run_id = TaskRuns {
            state: &state,
            project_id,
        }
        .retry(&task, user_of(&props))
        .await?;
        Ok(json!({ "taskId": task.id.to_string(), "runId": run_id.to_string() }))
    }
    .await;
    answer(result, &props)
}

/// `POST /code-task/retry-many` (`retryTasks`): the failed or stopped turns of several tasks
/// asked again at once - each as its own Try again is, one that cannot be said, the rest go
/// on. One press, however many tasks it picked.
pub(crate) async fn retry_many(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = std::collections::HashMap::new();
    let (props, project_id, body) = match changer(&state, headers, params, &raw, true).await {
        Ok(changer) => changer,
        Err(refusal) => return refusal,
    };
    let result = async {
        let ids = read_ids(body.get("taskIds"))?;
        if ids.is_empty() {
            return Err(DbError::BadData("Pick the tasks to try again.".to_string()));
        }
        let runs = TaskRuns {
            state: &state,
            project_id,
        };
        let mut retried = 0;
        let mut failed = Vec::new();
        for task_id in ids {
            let tried = async {
                let task =
                    task_the_caller_may_continue(&state, &props, project_id, &task_id.to_string())
                        .await?;
                runs.retry(&task, user_of(&props)).await
            }
            .await;
            match tried {
                Ok(_) => retried += 1,
                Err(error) => {
                    if let DbError::Database(detail) = &error {
                        tracing::error!(error = %detail, "a task could not be tried again");
                    }
                    let message = match &error {
                        DbError::Database(_) => String::new(),
                        other => other.to_string(),
                    };
                    failed.push(json!({
                        "taskId": task_id.to_string(),
                        "message": if message.is_empty() {
                            "This task could not be tried again.".to_string()
                        } else {
                            message
                        },
                    }));
                }
            }
        }
        Ok(json!({ "retried": retried, "failed": failed }))
    }
    .await;
    answer(result, &props)
}

/// `POST /code-task/stop/:taskId` (`stopTask`): whoever may ask AI in the repository may stop
/// it; nothing else of AI is needed to stop work.
pub(crate) async fn stop(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("taskId", &task_id);
    let (props, project_id, _) = match changer(&state, headers, params, &raw, false).await {
        Ok(changer) => changer,
        Err(refusal) => return refusal,
    };
    let result = async {
        let (task, repository) = readable_task(&state, &props, project_id, &task_id).await?;
        let may_stop = match &repository {
            Some(repository) => {
                state
                    .access(&props, project_id)
                    .can_ask(repository.id)
                    .await?
            }
            None => false,
        };
        if !may_stop {
            return Err(DbError::NotAuthorized(
                CODE_TASK_STOP_REFUSED_MESSAGE.to_string(),
            ));
        }
        let runs = state.runs(project_id);
        let stopped_by = match user_of(&props) {
            Some(user) => runs
                .people(&[user])
                .await?
                .remove(&user)
                .unwrap_or_default(),
            None => String::new(),
        };
        let stopped = TaskRuns {
            state: &state,
            project_id,
        }
        .stop(&task, &stopped_by)
        .await?;
        Ok(json!({ "stopped": stopped }))
    }
    .await;
    answer(result, &props)
}

/// `POST /code-task/review-again/:taskId` (`reviewAgain`): a pull request's production review
/// asked for again, now - its task queued again
/// ([`crate::production_review::queue::ProductionReviewQueue`]), as a push or a
/// command asks. For whoever may ask AI in its repository; the repository must still be
/// reached - through the GitHub App, or its GitLab, Forgejo or Gitea connection. A server that
/// reviews no pull request says so past Node's checks.
pub(crate) async fn review_again(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("taskId", &task_id);
    let (props, project_id, _) = match changer(&state, headers, params, &raw, false).await {
        Ok(changer) => changer,
        Err(refusal) => return refusal,
    };
    let result: Result<Value, DbError> = async {
        let (task, repository) = readable_task(&state, &props, project_id, &task_id).await?;
        if !CodeFixTaskType::is_production_review(task.code_fix_task_type.as_deref()) {
            return Err(DbError::BadData(
                CODE_TASK_NOT_A_PRODUCTION_REVIEW_MESSAGE.to_string(),
            ));
        }
        let refused = || DbError::NotAuthorized(CODE_TASK_REVIEW_AGAIN_REFUSED_MESSAGE.to_string());
        let Some(repository) = repository else {
            return Err(refused());
        };
        if !state
            .access(&props, project_id)
            .can_ask(repository.id)
            .await?
        {
            return Err(refused());
        }
        let Some(reviews) = state.production_reviews() else {
            return Err(DbError::BadData(
                PRODUCTION_REVIEWS_NOT_SERVED_MESSAGE.to_string(),
            ));
        };
        let not_a_review =
            || DbError::BadData(CODE_TASK_NOT_A_PRODUCTION_REVIEW_MESSAGE.to_string());
        let task_context = task.task_context.as_ref();
        let (Some(reviewed), Some(review)) = (
            reviewed_pull_request(task_context),
            ProductionReviewTaskContext::read(task_context),
        ) else {
            return Err(not_a_review());
        };
        let title = task.title.clone().unwrap_or_default();
        let host = if reviewed.provider == CodeRepositoryType::GitHub {
            // On GitHub, through the installation the project is bound to, which must be the
            // one the repository was connected through.
            let installation_id = reachable_installation_id(&state, project_id, repository.id)
                .await?
                .ok_or_else(|| {
                    DbError::BadData(CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE.to_string())
                })?;
            let github = GitHubTaskContext::read(task_context)
                .filter(|github| github.pull_request_number.is_some())
                .ok_or_else(not_a_review)?;
            ReviewedHost::GitHub {
                installation_id,
                organization_name: repository
                    .organization_name
                    .clone()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(github.organization_name),
                repository_name: repository
                    .repository_name
                    .clone()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(github.repository_name),
            }
        } else {
            // On GitLab, Forgejo or Gitea, through its connection, which must still work and
            // be on the host the review was asked on.
            let summaries = connection_summaries(state.db(), project_id, &[repository.id]).await?;
            match summaries.get(&repository.id) {
                Some(summary)
                    if summary.provider == reviewed.provider
                        && summary.state == ConnectionState::Connected
                        && summary.is_reachable_from_server => {}
                summary => return Err(DbError::BadData(not_reachable_message(summary))),
            }
            ReviewedHost::CodeHost {
                provider: reviewed.provider,
                pull_request_url: None,
            }
        };
        reviews
            .queue()
            .request(&ProductionReviewRequest {
                project_id,
                code_repository_id: repository.id,
                pull_request_number: reviewed.number,
                pull_request_title: title,
                head_sha: review.head_sha().to_string(),
                is_from_fork: reviewed.is_from_fork,
                trigger: ProductionReviewTrigger::OneUptime,
                is_author_trusted: review.is_author_trusted(),
                requested_by_login: None,
                requested_by_user_id: user_of(&props),
                is_immediate: true,
                host,
            })
            .await
            .map_err(|error| {
                DbError::Database(format!("Asking for a production review failed: {error}"))
            })?;
        Ok(json!({ "taskId": task.id.to_string() }))
    }
    .await;
    answer(result, &props)
}

/// `POST /code-task/review-pull-request/:repositoryId` (`reviewPullRequest`): one of a
/// repository's pull requests reviewed against production now, by its number - any of them,
/// one from a fork, a bot or anyone else too, which is never reviewed on its own
/// ([`crate::production_review::ask`]). For whoever may ask AI in the repository. Body:
/// `{ number }` - 12, "12", "#12" or "!12". Answers the review's task. A server that reviews no
/// pull request says so past Node's checks.
pub(crate) async fn review_pull_request(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(repository_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("repositoryId", &repository_id);
    let (props, project_id, body) = match changer(&state, headers, params, &raw, false).await {
        Ok(changer) => changer,
        Err(refusal) => return refusal,
    };
    let result: Result<Value, DbError> = async {
        let repository_id = read_id(Some(&json!(repository_id)), "repository")?;
        let access = state.access(&props, project_id);
        let readable = access.get_readable_repository(repository_id).await?;
        if !access.can_ask(repository_id).await? {
            return Err(DbError::NotAuthorized(
                CODE_TASK_REVIEW_PULL_REQUEST_REFUSED_MESSAGE.to_string(),
            ));
        }
        let provider = readable.provider();
        let Some(number) = read_pull_request_number(body.get("number")) else {
            return Err(DbError::BadData(pull_request_number_refused_message(
                provider,
            )));
        };
        let Some(reviews) = state.production_reviews() else {
            if !provider.has_production_review() {
                return Err(DbError::BadData(
                    PRODUCTION_REVIEW_NO_PULL_REQUESTS_MESSAGE.to_string(),
                ));
            }
            return Err(DbError::BadData(
                PRODUCTION_REVIEWS_NOT_SERVED_MESSAGE.to_string(),
            ));
        };
        // How it is reached, read as OneUptime itself: never part of what a reader sees.
        let repository = asked_repository(&state, project_id, repository_id)
            .await?
            .ok_or_else(|| DbError::NotFound(CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE.to_string()))?;
        let run = reviews
            .ask(project_id, &repository, number, user_of(&props))
            .await
            .map_err(|refused| match refused {
                AskRefused::BadData(message) => DbError::BadData(message),
                AskRefused::Failed(message) => DbError::Database(message),
            })?;
        Ok(json!({ "taskId": run.id.to_string() }))
    }
    .await;
    answer(result, &props)
}

/// The repository a review is asked for, as OneUptime itself reads it - how it is reached is no
/// reader's to see (`CODE_HOST_REPOSITORY_SELECT`) - or none.
async fn asked_repository(
    state: &CodeTaskApiState,
    project_id: Uuid,
    repository_id: Uuid,
) -> Result<Option<AskedRepository>, DbError> {
    let failed =
        |error: sqlx::Error| DbError::Database(format!("Reading a repository failed: {error}"));
    let Some(row) = sqlx::query(
        r#"SELECT "repositoryHostedAt", "gitHubAppInstallationId", "organizationName",
                  "repositoryName"
           FROM "CodeRepository"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .fetch_optional(state.pool())
    .await
    .map_err(failed)?
    else {
        return Ok(None);
    };
    Ok(Some(AskedRepository {
        id: repository_id,
        provider: CodeRepositoryType::read(
            row.try_get::<Option<String>, _>("repositoryHostedAt")
                .map_err(failed)?
                .as_deref(),
        ),
        github_app_installation_id: row.try_get("gitHubAppInstallationId").map_err(failed)?,
        organization_name: row.try_get("organizationName").map_err(failed)?,
        repository_name: row.try_get("repositoryName").map_err(failed)?,
    }))
}

/// `CodeTaskGate.getReachableInstallationId`: the GitHub App installation AI reaches the
/// repository through - the one bound to the project, which must be the one the repository
/// was connected through - or none.
async fn reachable_installation_id(
    state: &CodeTaskApiState,
    project_id: Uuid,
    repository_id: Uuid,
) -> Result<Option<String>, DbError> {
    let Some(bound) = bound_installation_id(state.db(), project_id).await? else {
        return Ok(None);
    };
    let repository = asked_repository(state, project_id, repository_id).await?;
    Ok(repository
        .filter(|repository| {
            repository.provider == CodeRepositoryType::GitHub
                && repository.github_app_installation_id.as_deref() == Some(bound.as_str())
        })
        .map(|_| bound))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_the_first_line_of_the_request_cut_at_a_word() {
        assert_eq!(
            title_from_message("\n\n## Fix   the login\nmore"),
            "Fix the login"
        );
        assert_eq!(title_from_message("> # quoted"), "quoted");
        let long = format!("{} tail", "word ".repeat(30));
        let title = title_from_message(&long);
        assert!(title.ends_with('…'), "{title}");
        assert!(utf16_len(&title) <= MAX_TITLE_LENGTH, "{title}");
        assert!(!title.contains("wor…"), "{title}");
    }

    #[test]
    fn a_message_is_trimmed_and_held_to_its_limit() {
        assert_eq!(
            read_message(Some(&json!("  hi  "))).ok(),
            Some("hi".to_string())
        );
        let refusal = |raw: Value| match read_message(Some(&raw)) {
            Err(DbError::BadData(message)) => message,
            other => format!("{other:?}"),
        };
        assert_eq!(refusal(json!("   ")), "Write what you want AI to do.");
        assert_eq!(refusal(json!(7)), "Write what you want AI to do.");
        assert_eq!(
            refusal(json!("x".repeat(10_001))),
            "A request can be at most 10000 characters long. Add long text as a note instead."
        );
    }

    #[test]
    fn a_branch_is_one_git_takes_or_none() {
        assert_eq!(read_branch(None).ok(), Some(None));
        assert_eq!(read_branch(Some(&json!("  "))).ok(), Some(None));
        assert_eq!(
            read_branch(Some(&json!(" feature/x "))).ok(),
            Some(Some("feature/x".to_string()))
        );
        assert!(read_branch(Some(&json!("a..b"))).is_err());
        assert!(read_branch(Some(&json!(3))).is_err());
    }

    #[test]
    fn the_try_again_window_ends_on_its_boundary() {
        let at = |ms: i64| DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_default();
        assert_eq!(seconds_until_window_end(at(0)), 900);
        assert_eq!(seconds_until_window_end(at(899_500)), 1);
        assert_eq!(seconds_until_window_end(at(900_000 + 1)), 900);
    }
}
