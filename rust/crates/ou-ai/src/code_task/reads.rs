//! What Code reads of code-fix runs, their pull requests and their steps, as Node's
//! `CodeTaskThread`, `CodeTaskListRows`, `CodeTaskListQuery` and `CodeTaskStats` read them:
//! every statement pinned to the project and to code-fix runs, and held, where Node holds
//! it, to the runs the reader may read ([`run_about_sql`]).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps, ParamBinder, SqlParam};
use serde_json::Value;
use sqlx::postgres::PgRow as SqlRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::filter::{carried_records_sql, readable_runs_sql, run_about_sql};

/// The kind of run a code task is made of (`AIRunType.CodeFix`).
pub(crate) const CODE_FIX: &str = "CodeFix";

/// The recipe of a pull request's production review.
pub(crate) const PRODUCTION_REVIEW: &str = "GitHubPullRequestProductionReview";

/// The statuses of a turn still at work (`WORKING_STATUSES`).
pub(crate) const WORKING_STATUSES: [&str; 3] = ["Queued", "Running", "WaitingForApproval"];

/// The most turns a conversation is read with (`MAX_TURNS_PER_TASK`).
pub(crate) const MAX_TURNS_PER_TASK: i64 = 200;

/// The most steps a turn is read with (`MAX_STEPS_PER_TURN`).
pub(crate) const MAX_STEPS_PER_TURN: i64 = 400;

/// The most rows of one kind read for a task (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// A pull request's state while it is open, as stored.
const OPEN: &str = "open";

/// The columns a turn is read with (`CODE_TASK_TURN_SELECT`), with its context.
const TURN_COLUMNS: &str = r#""_id", "projectId", "codeFixTaskType", "codeRepositoryId", "codeTaskId", "taskNumber"::bigint AS "taskNumber", "title", "status", "needsUserInput", "userId", "createdAt", "startedAt", "completedAt", "errorMessage", "autoRetryCount"::bigint AS "autoRetryCount", "nextAttemptAt", "retryReason", "triggeredByTelemetryExceptionId", "triggeredByIncidentId", "triggeredByAlertId", "triggeredByAiInsightId", "triggeredBySecurityCaseId", "taskContext""#;

/// What a conversation reads of a turn beside: its outcome and its changes.
const DETAIL_COLUMNS: &str = r#", "taskOutcome", "codeChanges""#;

/// A code-fix run - a turn of a task - as Code reads it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Turn {
    pub(crate) id: Uuid,
    pub(crate) code_fix_task_type: Option<String>,
    pub(crate) code_repository_id: Option<Uuid>,
    pub(crate) code_task_id: Option<Uuid>,
    pub(crate) task_number: Option<i64>,
    pub(crate) title: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) needs_user_input: Option<bool>,
    pub(crate) user_id: Option<Uuid>,
    pub(crate) created_at: Option<DateTime<Utc>>,
    pub(crate) started_at: Option<DateTime<Utc>>,
    pub(crate) completed_at: Option<DateTime<Utc>>,
    pub(crate) error_message: Option<String>,
    pub(crate) auto_retry_count: Option<i64>,
    pub(crate) next_attempt_at: Option<DateTime<Utc>>,
    pub(crate) retry_reason: Option<String>,
    pub(crate) triggered_by_telemetry_exception_id: Option<Uuid>,
    pub(crate) triggered_by_incident_id: Option<Uuid>,
    pub(crate) triggered_by_alert_id: Option<Uuid>,
    pub(crate) triggered_by_ai_insight_id: Option<Uuid>,
    pub(crate) triggered_by_security_case_id: Option<Uuid>,
    pub(crate) task_context: Option<Value>,
    pub(crate) task_outcome: Option<Value>,
    pub(crate) code_changes: Option<Value>,
}

impl Turn {
    fn from_row(row: &SqlRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            code_fix_task_type: row.try_get("codeFixTaskType")?,
            code_repository_id: row.try_get("codeRepositoryId")?,
            code_task_id: row.try_get("codeTaskId")?,
            task_number: row.try_get("taskNumber")?,
            title: row.try_get("title")?,
            status: row.try_get("status")?,
            needs_user_input: row.try_get("needsUserInput")?,
            user_id: row.try_get("userId")?,
            created_at: row.try_get("createdAt")?,
            started_at: row.try_get("startedAt")?,
            completed_at: row.try_get("completedAt")?,
            error_message: row.try_get("errorMessage")?,
            auto_retry_count: row.try_get("autoRetryCount")?,
            next_attempt_at: row.try_get("nextAttemptAt")?,
            retry_reason: row.try_get("retryReason")?,
            triggered_by_telemetry_exception_id: row.try_get("triggeredByTelemetryExceptionId")?,
            triggered_by_incident_id: row.try_get("triggeredByIncidentId")?,
            triggered_by_alert_id: row.try_get("triggeredByAlertId")?,
            triggered_by_ai_insight_id: row.try_get("triggeredByAiInsightId")?,
            triggered_by_security_case_id: row.try_get("triggeredBySecurityCaseId")?,
            task_context: row.try_get("taskContext")?,
            task_outcome: row.try_get("taskOutcome").ok().flatten(),
            code_changes: row.try_get("codeChanges").ok().flatten(),
        })
    }
}

/// What a statement failed with, as a server error.
fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("Reading code tasks failed: {error}"))
}

/// `sql` run with `params`, its rows.
pub(crate) async fn fetch(
    pool: &PgPool,
    sql: String,
    params: Vec<SqlParam>,
) -> Result<Vec<SqlRow>, DbError> {
    let mut query = sqlx::query(AssertSqlSafe(sql));
    for param in params {
        query = match param {
            SqlParam::Text(value) => query.bind(value),
            SqlParam::Uuid(value) => query.bind(value),
            SqlParam::Bool(value) => query.bind(value),
            SqlParam::I64(value) => query.bind(value),
            SqlParam::F64(value) => query.bind(value),
            SqlParam::Json(value) => query.bind(sqlx::types::Json(value)),
            SqlParam::Bytes(value) => query.bind(value),
            SqlParam::Timestamp(value) => query.bind(value),
            SqlParam::TextArray(value) => query.bind(value),
            SqlParam::UuidArray(value) => query.bind(value),
            SqlParam::Null => query.bind(Option::<String>::None),
        };
    }
    query.fetch_all(pool).await.map_err(failed)
}

/// The turns `sql` reads.
async fn fetch_turns(
    pool: &PgPool,
    sql: String,
    params: Vec<SqlParam>,
) -> Result<Vec<Turn>, DbError> {
    fetch(pool, sql, params)
        .await?
        .iter()
        .map(Turn::from_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)
}

/// The columns of a turn, with its outcome and changes when `detailed`.
fn columns(detailed: bool) -> String {
    if detailed {
        format!("{TURN_COLUMNS}{DETAIL_COLUMNS}")
    } else {
        TURN_COLUMNS.to_string()
    }
}

/// A count a statement read.
fn count_of(row: &SqlRow, column: &str) -> i64 {
    row.try_get::<Option<i64>, _>(column)
        .ok()
        .flatten()
        .unwrap_or(0)
        .max(0)
}

/// What reads Code's runs: the project, and whose reads are held.
pub(crate) struct Runs<'a> {
    pub(crate) pool: &'a PgPool,
    pub(crate) project_id: Uuid,
}

impl Runs<'_> {
    /// One of the project's code-fix runs, `filter` held to what `reader` may read when given.
    async fn find_one(
        &self,
        run_id: Uuid,
        first_turn_only: bool,
        reader: Option<&InteractionProps>,
        detailed: bool,
    ) -> Result<Option<Turn>, DbError> {
        let mut binder = ParamBinder::new();
        let id = binder.push(SqlParam::Uuid(run_id));
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let mut sql = format!(
            "SELECT {} FROM \"AIRun\" WHERE \"_id\" = {id} AND \"projectId\" = {project} AND \
             \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL",
            columns(detailed)
        );
        if first_turn_only {
            sql.push_str(" AND \"codeTaskId\" IS NULL");
        }
        if let Some(reader) = reader {
            if let Some(readable) = run_about_sql("\"AIRun\"", reader, &mut binder)? {
                sql.push_str(&format!(" AND {readable}"));
            }
        }
        sql.push_str(" LIMIT 1");
        Ok(fetch_turns(self.pool, sql, binder.into_params())
            .await?
            .into_iter()
            .next())
    }

    /// Those of the runs `ids` that `reader` may read (`CodeTaskThread.findTasksHiddenFrom`, the
    /// other way round).
    pub(crate) async fn readable_ids(
        &self,
        ids: &[Uuid],
        reader: &InteractionProps,
    ) -> Result<HashSet<Uuid>, DbError> {
        let mut binder = ParamBinder::new();
        let Some(readable) = run_about_sql("\"AIRun\"", reader, &mut binder)? else {
            return Ok(ids.iter().copied().collect());
        };
        let ids = binder.push(SqlParam::UuidArray(ids.to_vec()));
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let sql = format!(
            "SELECT \"_id\" FROM \"AIRun\" WHERE \"_id\" = ANY({ids}) AND \"projectId\" = \
             {project} AND {readable}"
        );
        fetch(self.pool, sql, binder.into_params())
            .await?
            .iter()
            .map(|row| row.try_get::<Uuid, _>("_id"))
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    /// `CodeTaskThread.findTask`: the task `task_id` names - itself, or the task a reply of it
    /// answers - read as `reader` may read it.
    pub(crate) async fn find_task(
        &self,
        task_id: Uuid,
        reader: Option<&InteractionProps>,
        detailed: bool,
    ) -> Result<Option<Turn>, DbError> {
        let Some(run) = self.find_one(task_id, false, reader, detailed).await? else {
            return Ok(None);
        };
        match run.code_task_id {
            None => Ok(Some(run)),
            Some(task) => self.find_one(task, true, reader, detailed).await,
        }
    }

    /// A run of the project, a turn of `task` when it is not the task itself.
    pub(crate) async fn find_turn(
        &self,
        task_id: Uuid,
        run_id: Uuid,
        detailed: bool,
    ) -> Result<Option<Turn>, DbError> {
        let mut binder = ParamBinder::new();
        let id = binder.push(SqlParam::Uuid(run_id));
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let mut sql = format!(
            "SELECT {} FROM \"AIRun\" WHERE \"_id\" = {id} AND \"projectId\" = {project} AND \
             \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL",
            columns(detailed)
        );
        if run_id != task_id {
            let task = binder.push(SqlParam::Uuid(task_id));
            sql.push_str(&format!(" AND \"codeTaskId\" = {task}"));
        }
        sql.push_str(" LIMIT 1");
        Ok(fetch_turns(self.pool, sql, binder.into_params())
            .await?
            .into_iter()
            .next())
    }

    /// `CodeTaskThread.getTurns`: the task, then its newest replies, oldest first, and how
    /// many older replies were left out.
    pub(crate) async fn turns(
        &self,
        task: &Turn,
        detailed: bool,
    ) -> Result<(Vec<Turn>, i64), DbError> {
        self.turns_created_before(task, None, detailed).await
    }

    /// [`Self::turns`], of the replies asked before `created_before` when given
    /// (`getTurns`' `createdBefore`).
    pub(crate) async fn turns_created_before(
        &self,
        task: &Turn,
        created_before: Option<DateTime<Utc>>,
        detailed: bool,
    ) -> Result<(Vec<Turn>, i64), DbError> {
        let mut binder = ParamBinder::new();
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let task_id = binder.push(SqlParam::Uuid(task.id));
        let before = created_before_clause(created_before, &mut binder);
        let limit = binder.push(SqlParam::I64(MAX_TURNS_PER_TASK - 1));
        let sql = format!(
            "SELECT {} FROM \"AIRun\" WHERE \"projectId\" = {project} AND \"runType\" = \
             '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \"codeTaskId\" = {task_id}{before} ORDER \
             BY \"createdAt\" DESC, \"_id\" ASC LIMIT {limit}",
            columns(detailed)
        );
        let mut replies = fetch_turns(self.pool, sql, binder.into_params()).await?;
        replies.reverse();
        let read = i64::try_from(replies.len()).unwrap_or(i64::MAX);
        let left_out = if read < MAX_TURNS_PER_TASK - 1 {
            0
        } else {
            (self.count_replies(task.id, created_before).await? - read).max(0)
        };
        let mut turns = vec![task.clone()];
        turns.extend(replies);
        Ok((turns, left_out))
    }

    /// How many replies the task has (asked before `created_before`, when given).
    async fn count_replies(
        &self,
        task_id: Uuid,
        created_before: Option<DateTime<Utc>>,
    ) -> Result<i64, DbError> {
        let mut binder = ParamBinder::new();
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let task = binder.push(SqlParam::Uuid(task_id));
        let before = created_before_clause(created_before, &mut binder);
        let rows = fetch(
            self.pool,
            format!(
                "SELECT COUNT(*)::bigint AS \"count\" FROM \"AIRun\" WHERE \"projectId\" = \
                 {project} AND \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \
                 \"codeTaskId\" = {task}{before}"
            ),
            binder.into_params(),
        )
        .await?;
        Ok(rows.first().map(|row| count_of(row, "count")).unwrap_or(0))
    }

    /// Every run of the task: itself, then its replies, newest first (`getRunIds`).
    pub(crate) async fn run_ids(&self, task_id: Uuid) -> Result<Vec<Uuid>, DbError> {
        let rows = fetch(
            self.pool,
            format!(
                "SELECT \"_id\" FROM \"AIRun\" WHERE \"projectId\" = $1 AND \"runType\" = \
                 '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \"codeTaskId\" = $2 ORDER BY \
                 \"createdAt\" DESC, \"_id\" ASC LIMIT {LIMIT_PER_PROJECT}"
            ),
            vec![SqlParam::Uuid(self.project_id), SqlParam::Uuid(task_id)],
        )
        .await?;
        let mut ids = vec![task_id];
        ids.extend(
            rows.iter()
                .filter_map(|row| row.try_get::<Uuid, _>("_id").ok()),
        );
        Ok(ids)
    }

    /// `CodeTaskThread.getTurnsLeftOut`: the replies a conversation does not show - older
    /// than the oldest it shows - oldest first.
    pub(crate) async fn turns_left_out(
        &self,
        task_id: Uuid,
        shown_replies: &[Turn],
    ) -> Result<Vec<Turn>, DbError> {
        let Some(oldest) = shown_replies.first().and_then(|turn| turn.created_at) else {
            return Ok(Vec::new());
        };
        let shown: Vec<Uuid> = shown_replies.iter().map(|turn| turn.id).collect();
        let sql = format!(
            "SELECT {TURN_COLUMNS}, \"taskOutcome\" FROM \"AIRun\" WHERE \"projectId\" = $1 AND \
             \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \"codeTaskId\" = $2 AND \
             \"createdAt\" <= $3 AND NOT (\"_id\" = ANY($4::uuid[])) ORDER BY \"createdAt\" DESC, \
             \"_id\" ASC LIMIT {LIMIT_PER_PROJECT}"
        );
        let mut turns = fetch_turns(
            self.pool,
            sql,
            vec![
                SqlParam::Uuid(self.project_id),
                SqlParam::Uuid(task_id),
                SqlParam::Timestamp(oldest),
                SqlParam::UuidArray(shown),
            ],
        )
        .await?;
        turns.reverse();
        Ok(turns)
    }

    /// How many of the task's replies come before the reply `reply_id`
    /// (`getRepliesBeforeStatement`).
    async fn count_replies_before(&self, task_id: Uuid, reply_id: Uuid) -> Result<i64, DbError> {
        let rows = fetch(
            self.pool,
            format!(
                "SELECT COUNT(*)::bigint AS \"before\" FROM \"AIRun\" AS \"reply\" JOIN \"AIRun\" \
                 AS \"turn\" ON \"turn\".\"_id\" = $3 WHERE \"reply\".\"projectId\" = $1 AND \
                 \"reply\".\"runType\" = '{CODE_FIX}' AND \"reply\".\"deletedAt\" IS NULL AND \
                 \"reply\".\"codeTaskId\" = $2 AND (\"reply\".\"createdAt\" < \
                 \"turn\".\"createdAt\" OR (\"reply\".\"createdAt\" = \"turn\".\"createdAt\" AND \
                 \"reply\".\"_id\" > \"turn\".\"_id\"))"
            ),
            vec![
                SqlParam::Uuid(self.project_id),
                SqlParam::Uuid(task_id),
                SqlParam::Uuid(reply_id),
            ],
        )
        .await?;
        Ok(rows.first().map(|row| count_of(row, "before")).unwrap_or(0))
    }

    /// `CodeTaskThread.findReply`: a reply of the task, with its number in the conversation.
    pub(crate) async fn find_reply(
        &self,
        task_id: Uuid,
        run_id: Uuid,
    ) -> Result<Option<(Turn, i64)>, DbError> {
        if run_id == task_id {
            return Ok(None);
        }
        let Some(turn) = self.find_turn(task_id, run_id, true).await? else {
            return Ok(None);
        };
        let before = self.count_replies_before(task_id, turn.id).await?;
        Ok(Some((turn, 2 + before)))
    }

    /// `CodeTaskThread.getRepliesBefore`: up to `limit` replies before the reply
    /// `before_run_id`, oldest first, and the number of the first of them. None when the task
    /// has no such reply.
    pub(crate) async fn replies_before(
        &self,
        task_id: Uuid,
        before_run_id: Uuid,
        limit: i64,
    ) -> Result<Option<(Vec<Turn>, i64)>, DbError> {
        if before_run_id == task_id
            || self
                .find_turn(task_id, before_run_id, false)
                .await?
                .is_none()
        {
            return Ok(None);
        }
        let sql = format!(
            "SELECT {TURN_COLUMNS}{DETAIL_COLUMNS} FROM \"AIRun\" AS \"reply\" WHERE \"_id\" IN \
             (SELECT \"reply\".\"_id\" FROM \"AIRun\" AS \"reply\" JOIN \"AIRun\" AS \"turn\" ON \
             \"turn\".\"_id\" = $3 WHERE \"reply\".\"projectId\" = $1 AND \"reply\".\"runType\" = \
             '{CODE_FIX}' AND \"reply\".\"deletedAt\" IS NULL AND \"reply\".\"codeTaskId\" = $2 \
             AND (\"reply\".\"createdAt\" < \"turn\".\"createdAt\" OR (\"reply\".\"createdAt\" = \
             \"turn\".\"createdAt\" AND \"reply\".\"_id\" > \"turn\".\"_id\")) ORDER BY \
             \"reply\".\"createdAt\" DESC, \"reply\".\"_id\" ASC LIMIT $4) ORDER BY \"createdAt\" \
             ASC, \"_id\" DESC"
        );
        let turns = fetch_turns(
            self.pool,
            sql,
            vec![
                SqlParam::Uuid(self.project_id),
                SqlParam::Uuid(task_id),
                SqlParam::Uuid(before_run_id),
                SqlParam::I64(limit.max(1)),
            ],
        )
        .await?;
        let before = self.count_replies_before(task_id, before_run_id).await?;
        let read = i64::try_from(turns.len()).unwrap_or(0);
        Ok(Some((turns, 2 + (before - read).max(0))))
    }

    /// The tasks `ids` names, in that order, read as `reader` may read them when given
    /// (`readTasksInOrder`, and the summaries' read).
    pub(crate) async fn tasks_in_order(
        &self,
        ids: &[Uuid],
        reader: Option<&InteractionProps>,
        first_turns_only: bool,
    ) -> Result<Vec<Turn>, DbError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut binder = ParamBinder::new();
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let named = binder.push(SqlParam::UuidArray(ids.to_vec()));
        let mut sql = format!(
            "SELECT {TURN_COLUMNS} FROM \"AIRun\" WHERE \"projectId\" = {project} AND \"runType\" \
             = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \"_id\" = ANY({named}::uuid[])"
        );
        if first_turns_only {
            sql.push_str(" AND \"codeTaskId\" IS NULL");
        }
        if let Some(reader) = reader {
            if let Some(readable) = run_about_sql("\"AIRun\"", reader, &mut binder)? {
                sql.push_str(&format!(" AND {readable}"));
            }
        }
        let rows = fetch_turns(self.pool, sql, binder.into_params()).await?;
        let mut by_id: HashMap<Uuid, Turn> = rows.into_iter().map(|row| (row.id, row)).collect();
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    }

    /// The pull requests the runs `run_ids` opened, newest first (`getPullRequests`).
    pub(crate) async fn pull_requests(
        &self,
        run_ids: &[Uuid],
    ) -> Result<Vec<PullRequest>, DbError> {
        if run_ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {PULL_REQUEST_COLUMNS} FROM \"AIAgentTaskPullRequest\" WHERE \"projectId\" = \
             $1 AND \"deletedAt\" IS NULL AND \"aiRunId\" = ANY($2::uuid[]) ORDER BY \"createdAt\" \
             DESC, \"_id\" ASC LIMIT {LIMIT_PER_PROJECT}"
        );
        fetch(
            self.pool,
            sql,
            vec![
                SqlParam::Uuid(self.project_id),
                SqlParam::UuidArray(run_ids.to_vec()),
            ],
        )
        .await?
        .iter()
        .map(PullRequest::from_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)
    }

    /// The pull requests `ids` names.
    async fn pull_requests_by_id(&self, ids: &[Uuid]) -> Result<Vec<PullRequest>, DbError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {PULL_REQUEST_COLUMNS} FROM \"AIAgentTaskPullRequest\" WHERE \"projectId\" = \
             $1 AND \"deletedAt\" IS NULL AND \"_id\" = ANY($2::uuid[])"
        );
        fetch(
            self.pool,
            sql,
            vec![
                SqlParam::Uuid(self.project_id),
                SqlParam::UuidArray(ids.to_vec()),
            ],
        )
        .await?
        .iter()
        .map(PullRequest::from_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)
    }

    /// `CodeTaskListRows.readReplies`: each task's replies - how many, its newest, and when
    /// its replies were last at work.
    pub(crate) async fn replies_read(
        &self,
        task_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, RepliesRead>, DbError> {
        let mut read = HashMap::new();
        if task_ids.is_empty() {
            return Ok(read);
        }
        let sql = format!(
            "WITH \"reply\" AS (SELECT \"_id\", \"codeTaskId\", \"createdAt\", \"completedAt\" \
             FROM \"AIRun\" WHERE \"projectId\" = $1 AND \"runType\" = '{CODE_FIX}' AND \
             \"deletedAt\" IS NULL AND \"codeTaskId\" = ANY($2::uuid[])), \"counted\" AS (SELECT \
             \"codeTaskId\", COUNT(*)::bigint AS \"replyCount\", MAX(GREATEST(\"createdAt\", \
             COALESCE(\"completedAt\", \"createdAt\"))) AS \"lastActivityAt\" FROM \"reply\" GROUP \
             BY \"codeTaskId\"), \"newest\" AS (SELECT DISTINCT ON (\"codeTaskId\") \"codeTaskId\", \
             \"_id\" FROM \"reply\" ORDER BY \"codeTaskId\", \"createdAt\" DESC, \"_id\" ASC) \
             SELECT \"counted\".\"codeTaskId\" AS \"taskId\", \"newest\".\"_id\" AS \
             \"newestReplyId\", \"counted\".\"replyCount\", \"counted\".\"lastActivityAt\" FROM \
             \"counted\" JOIN \"newest\" ON \"newest\".\"codeTaskId\" = \"counted\".\"codeTaskId\""
        );
        let rows = fetch(
            self.pool,
            sql,
            vec![
                SqlParam::Uuid(self.project_id),
                SqlParam::UuidArray(task_ids.to_vec()),
            ],
        )
        .await?;
        let mut newest_ids = Vec::new();
        for row in &rows {
            let Ok(task_id) = row.try_get::<Uuid, _>("taskId") else {
                continue;
            };
            let newest: Option<Uuid> = row.try_get("newestReplyId").ok();
            if let Some(newest) = newest {
                newest_ids.push(newest);
            }
            read.insert(
                task_id,
                RepliesRead {
                    count: count_of(row, "replyCount"),
                    newest_id: newest,
                    newest: None,
                    last_activity_at: row.try_get("lastActivityAt").ok().flatten(),
                },
            );
        }
        for reply in self.tasks_in_order(&newest_ids, None, false).await? {
            let Some(task_id) = reply.code_task_id else {
                continue;
            };
            if let Some(entry) = read.get_mut(&task_id) {
                if entry.newest_id == Some(reply.id) {
                    entry.newest = Some(reply);
                }
            }
        }
        Ok(read)
    }

    /// `CodeTaskListRows.readOutcomes`: each task's changes over its turns, and its last reply.
    pub(crate) async fn outcomes_read(
        &self,
        task_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, OutcomesRead>, DbError> {
        let mut read = HashMap::new();
        if task_ids.is_empty() {
            return Ok(read);
        }
        let sql = format!(
            "WITH \"turn\" AS (SELECT COALESCE(\"codeTaskId\", \"_id\") AS \"taskId\", \"_id\", \
             \"createdAt\", \"codeTaskId\" IS NULL AS \"isFirst\", CASE WHEN \
             jsonb_typeof(\"taskOutcome\" -> 'filesChanged') = 'array' THEN \"taskOutcome\" -> \
             'filesChanged' END AS \"filesChanged\", CASE WHEN jsonb_typeof(\"taskOutcome\" -> \
             'summary') = 'string' THEN \"taskOutcome\" ->> 'summary' END AS \"reply\" FROM \
             \"AIRun\" WHERE \"projectId\" = $1 AND \"runType\" = '{CODE_FIX}' AND \"deletedAt\" \
             IS NULL AND \"taskOutcome\" IS NOT NULL AND ((\"codeTaskId\" IS NULL AND \"_id\" = \
             ANY($2::uuid[])) OR \"codeTaskId\" = ANY($2::uuid[]))), \"fileChange\" AS (SELECT \
             \"turn\".\"taskId\", \"changed\".\"value\" AS \"entry\" FROM \"turn\" CROSS JOIN \
             LATERAL jsonb_array_elements(\"turn\".\"filesChanged\") AS \"changed\" WHERE \
             jsonb_typeof(\"changed\".\"value\" -> 'path') = 'string'), \"changes\" AS (SELECT \
             \"taskId\", COUNT(DISTINCT \"entry\" ->> 'path')::bigint AS \"files\", SUM(CASE WHEN \
             jsonb_typeof(\"entry\" -> 'additions') = 'number' THEN GREATEST(floor((\"entry\" ->> \
             'additions')::numeric), 0) ELSE 0 END)::bigint AS \"additions\", SUM(CASE WHEN \
             jsonb_typeof(\"entry\" -> 'deletions') = 'number' THEN GREATEST(floor((\"entry\" ->> \
             'deletions')::numeric), 0) ELSE 0 END)::bigint AS \"deletions\" FROM \"fileChange\" \
             GROUP BY \"taskId\"), \"said\" AS (SELECT DISTINCT ON (\"taskId\") \"taskId\", \
             \"reply\" FROM \"turn\" WHERE btrim(\"reply\", $3) <> '' ORDER BY \"taskId\", \
             \"isFirst\" ASC, \"createdAt\" DESC, \"_id\" ASC) SELECT COALESCE(\"changes\".\"taskId\", \
             \"said\".\"taskId\") AS \"taskId\", \"changes\".\"files\", \"changes\".\"additions\", \
             \"changes\".\"deletions\", \"said\".\"reply\" FROM \"changes\" FULL OUTER JOIN \"said\" \
             ON \"said\".\"taskId\" = \"changes\".\"taskId\""
        );
        let rows = fetch(
            self.pool,
            sql,
            vec![
                SqlParam::Uuid(self.project_id),
                SqlParam::UuidArray(task_ids.to_vec()),
                SqlParam::Text(TRIMMED_CHARACTERS.to_string()),
            ],
        )
        .await?;
        for row in &rows {
            let Ok(task_id) = row.try_get::<Uuid, _>("taskId") else {
                continue;
            };
            let files = count_of(row, "files");
            let reply: Option<String> = row.try_get("reply").ok().flatten();
            read.insert(
                task_id,
                OutcomesRead {
                    changes: (files > 0).then(|| ChangeStats {
                        files,
                        additions: count_of(row, "additions"),
                        deletions: count_of(row, "deletions"),
                    }),
                    last_reply: reply.filter(|reply| !reply.trim().is_empty()),
                },
            );
        }
        Ok(read)
    }

    /// `CodeTaskListRows.readPullRequests`: the pull request each task shows - its newest open
    /// one, else its newest.
    pub(crate) async fn shown_pull_requests(
        &self,
        task_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, PullRequest>, DbError> {
        let mut shown = HashMap::new();
        if task_ids.is_empty() {
            return Ok(shown);
        }
        let sql = format!(
            "SELECT DISTINCT ON (\"taskId\") \"taskId\", \"pullRequestId\" FROM (SELECT \
             COALESCE(\"turn\".\"codeTaskId\", \"turn\".\"_id\") AS \"taskId\", \
             \"pullRequest\".\"_id\" AS \"pullRequestId\", \
             COALESCE(NULLIF(\"pullRequest\".\"pullRequestState\", ''), $3) = $3 AS \"isOpen\", \
             \"pullRequest\".\"createdAt\" FROM \"AIAgentTaskPullRequest\" AS \"pullRequest\" JOIN \
             \"AIRun\" AS \"turn\" ON \"turn\".\"_id\" = \"pullRequest\".\"aiRunId\" WHERE \
             \"pullRequest\".\"projectId\" = $1 AND \"pullRequest\".\"deletedAt\" IS NULL AND \
             \"turn\".\"projectId\" = $1 AND \"turn\".\"runType\" = '{CODE_FIX}' AND \
             \"turn\".\"deletedAt\" IS NULL AND ((\"turn\".\"codeTaskId\" IS NULL AND \
             \"turn\".\"_id\" = ANY($2::uuid[])) OR \"turn\".\"codeTaskId\" = ANY($2::uuid[]))) AS \
             \"candidate\" ORDER BY \"taskId\", \"isOpen\" DESC, \"createdAt\" DESC, \
             \"pullRequestId\" ASC"
        );
        let rows = fetch(
            self.pool,
            sql,
            vec![
                SqlParam::Uuid(self.project_id),
                SqlParam::UuidArray(task_ids.to_vec()),
                SqlParam::Text(OPEN.to_string()),
            ],
        )
        .await?;
        let mut by_task = Vec::new();
        for row in &rows {
            if let (Ok(task), Ok(pull_request)) = (
                row.try_get::<Uuid, _>("taskId"),
                row.try_get::<Uuid, _>("pullRequestId"),
            ) {
                by_task.push((task, pull_request));
            }
        }
        let ids: Vec<Uuid> = by_task.iter().map(|(_, id)| *id).collect();
        let mut pull_requests: HashMap<Uuid, PullRequest> = self
            .pull_requests_by_id(&ids)
            .await?
            .into_iter()
            .map(|pull_request| (pull_request.id, pull_request))
            .collect();
        for (task, id) in by_task {
            if let Some(pull_request) = pull_requests.remove(&id) {
                shown.insert(task, pull_request);
            }
        }
        Ok(shown)
    }

    /// The steps of the runs `run_ids`: each run's newest `MAX_STEPS_PER_TURN` events, oldest
    /// first (`loadEvents`).
    pub(crate) async fn events(
        &self,
        run_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<Event>>, DbError> {
        let mut by_run: HashMap<Uuid, Vec<Event>> = HashMap::new();
        if run_ids.is_empty() {
            return Ok(by_run);
        }
        let sql = format!(
            "SELECT \"aiRunId\", \"sequence\"::bigint AS \"sequence\", \"eventType\", \
             \"toolName\", \"resultSummary\", \"createdAt\" FROM (SELECT *, ROW_NUMBER() OVER \
             (PARTITION BY \"aiRunId\" ORDER BY \"sequence\" DESC) AS \"rank\" FROM \"AIRunEvent\" \
             WHERE \"aiRunId\" = ANY($1::uuid[]) AND \"deletedAt\" IS NULL) AS \"event\" WHERE \
             \"rank\" <= {MAX_STEPS_PER_TURN} ORDER BY \"aiRunId\", \"sequence\" ASC"
        );
        let rows = fetch(self.pool, sql, vec![SqlParam::UuidArray(run_ids.to_vec())]).await?;
        for row in &rows {
            let event = Event::from_row(row).map_err(failed)?;
            by_run.entry(event.ai_run_id).or_default().push(event);
        }
        Ok(by_run)
    }

    /// The run's events from `from_sequence` on, up to `limit` (`getTurnProgress`).
    pub(crate) async fn events_from(
        &self,
        run_id: Uuid,
        from_sequence: i64,
        limit: i64,
    ) -> Result<Vec<Event>, DbError> {
        let rows = fetch(
            self.pool,
            "SELECT \"aiRunId\", \"sequence\"::bigint AS \"sequence\", \"eventType\", \"toolName\", \
             \"resultSummary\", \"createdAt\" FROM \"AIRunEvent\" WHERE \"aiRunId\" = $1 AND \
             \"deletedAt\" IS NULL AND \"sequence\" >= $2 ORDER BY \"sequence\" ASC LIMIT $3"
                .to_string(),
            vec![
                SqlParam::Uuid(run_id),
                SqlParam::I64(from_sequence),
                SqlParam::I64(limit),
            ],
        )
        .await?;
        rows.iter()
            .map(Event::from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)
    }

    /// `CodeTaskStats.getRepositoryStats`: what each repository's tasks are doing, as
    /// `reader` may read them.
    pub(crate) async fn repository_stats(
        &self,
        repository_ids: &[Uuid],
        reader: &InteractionProps,
    ) -> Result<HashMap<Uuid, RepositoryStats>, DbError> {
        let mut stats: HashMap<Uuid, RepositoryStats> = repository_ids
            .iter()
            .map(|id| (*id, RepositoryStats::default()))
            .collect();
        if repository_ids.is_empty() {
            return Ok(stats);
        }
        let not_tasks = server_run_task_types();

        let mut binder = ParamBinder::new();
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let ids = binder.push(SqlParam::UuidArray(repository_ids.to_vec()));
        let working = binder.push(SqlParam::TextArray(
            WORKING_STATUSES.iter().map(ToString::to_string).collect(),
        ));
        let types = binder.push(SqlParam::TextArray(not_tasks.clone()));
        let readable = readable_clause("\"AIRun\"", reader, &mut binder)?;
        let sql = format!(
            "SELECT \"codeRepositoryId\", COUNT(*) FILTER (WHERE \"status\" = \
             ANY({working}::text[]))::bigint AS \"working\", COUNT(*) FILTER (WHERE \"codeTaskId\" \
             IS NULL)::bigint AS \"taskCount\", MAX(GREATEST(\"createdAt\", COALESCE(\"completedAt\", \
             \"createdAt\"))) AS \"lastActivityAt\" FROM \"AIRun\" WHERE \"projectId\" = {project} \
             AND \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \"codeRepositoryId\" = \
             ANY({ids}::uuid[]) AND (\"codeFixTaskType\" IS NULL OR \"codeFixTaskType\" <> \
             ALL({types}::text[])){readable} GROUP BY \"codeRepositoryId\""
        );
        for row in fetch(self.pool, sql, binder.into_params()).await? {
            let Ok(id) = row.try_get::<Uuid, _>("codeRepositoryId") else {
                continue;
            };
            if let Some(entry) = stats.get_mut(&id) {
                entry.working = count_of(&row, "working");
                entry.task_count = count_of(&row, "taskCount");
                entry.last_activity_at = row.try_get("lastActivityAt").ok().flatten();
            }
        }

        let mut binder = ParamBinder::new();
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let ids = binder.push(SqlParam::UuidArray(repository_ids.to_vec()));
        let types = binder.push(SqlParam::TextArray(not_tasks));
        let readable = readable_clause("\"AIRun\"", reader, &mut binder)?;
        let sql = format!(
            "SELECT \"latest\".\"codeRepositoryId\", COUNT(*)::bigint AS \"waitingForYou\" FROM \
             (SELECT DISTINCT ON (COALESCE(\"codeTaskId\", \"_id\")) \"codeRepositoryId\", \
             \"status\", \"needsUserInput\" FROM \"AIRun\" WHERE \"projectId\" = {project} AND \
             \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \"codeRepositoryId\" = \
             ANY({ids}::uuid[]) AND (\"codeFixTaskType\" IS NULL OR \"codeFixTaskType\" <> \
             ALL({types}::text[])){readable} ORDER BY COALESCE(\"codeTaskId\", \"_id\"), \
             \"createdAt\" DESC) AS \"latest\" WHERE \"latest\".\"status\" = 'Completed' AND \
             \"latest\".\"needsUserInput\" = true GROUP BY \"latest\".\"codeRepositoryId\""
        );
        for row in fetch(self.pool, sql, binder.into_params()).await? {
            let Ok(id) = row.try_get::<Uuid, _>("codeRepositoryId") else {
                continue;
            };
            if let Some(entry) = stats.get_mut(&id) {
                entry.waiting_for_you = count_of(&row, "waitingForYou");
            }
        }

        let mut binder = ParamBinder::new();
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let ids = binder.push(SqlParam::UuidArray(repository_ids.to_vec()));
        let open = binder.push(SqlParam::Text(OPEN.to_string()));
        let mut readable = String::new();
        if let Some(runs) = readable_runs_sql(
            "\"AIAgentTaskPullRequest\".\"aiRunId\"",
            reader,
            &mut binder,
        )? {
            readable.push_str(&format!(" AND {runs}"));
        }
        if let Some(carried) =
            carried_records_sql("\"AIAgentTaskPullRequest\"", reader, &mut binder)?
        {
            readable.push_str(&format!(" AND {carried}"));
        }
        let sql = format!(
            "SELECT \"codeRepositoryId\", COUNT(*)::bigint AS \"openPullRequests\" FROM \
             \"AIAgentTaskPullRequest\" WHERE \"projectId\" = {project} AND \"deletedAt\" IS NULL \
             AND \"pullRequestState\" = {open} AND \"codeRepositoryId\" = ANY({ids}::uuid[])\
             {readable} GROUP BY \"codeRepositoryId\""
        );
        for row in fetch(self.pool, sql, binder.into_params()).await? {
            let Ok(id) = row.try_get::<Uuid, _>("codeRepositoryId") else {
                continue;
            };
            if let Some(entry) = stats.get_mut(&id) {
                entry.open_pull_requests = count_of(&row, "openPullRequests");
            }
        }
        Ok(stats)
    }

    /// `CodeTaskStats.getLastActivity`: when each repository's tasks were last at work.
    pub(crate) async fn last_activity(
        &self,
        repository_ids: &[Uuid],
        reader: &InteractionProps,
    ) -> Result<HashMap<Uuid, DateTime<Utc>>, DbError> {
        let mut last = HashMap::new();
        if repository_ids.is_empty() {
            return Ok(last);
        }
        let mut binder = ParamBinder::new();
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let ids = binder.push(SqlParam::UuidArray(repository_ids.to_vec()));
        let types = binder.push(SqlParam::TextArray(server_run_task_types()));
        let readable = readable_clause("\"AIRun\"", reader, &mut binder)?;
        let sql = format!(
            "SELECT \"codeRepositoryId\", MAX(GREATEST(\"createdAt\", COALESCE(\"completedAt\", \
             \"createdAt\"))) AS \"lastActivityAt\" FROM \"AIRun\" WHERE \"projectId\" = {project} \
             AND \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \"codeRepositoryId\" = \
             ANY({ids}::uuid[]) AND (\"codeFixTaskType\" IS NULL OR \"codeFixTaskType\" <> \
             ALL({types}::text[])){readable} GROUP BY \"codeRepositoryId\""
        );
        for row in fetch(self.pool, sql, binder.into_params()).await? {
            let (Ok(id), Ok(Some(at))) = (
                row.try_get::<Uuid, _>("codeRepositoryId"),
                row.try_get::<Option<DateTime<Utc>>, _>("lastActivityAt"),
            ) else {
                continue;
            };
            last.insert(id, at);
        }
        Ok(last)
    }

    /// `CodeTaskStats.countTasksWithoutRepository`.
    pub(crate) async fn count_tasks_without_repository(
        &self,
        reader: &InteractionProps,
    ) -> Result<i64, DbError> {
        let mut binder = ParamBinder::new();
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let readable = readable_clause("\"AIRun\"", reader, &mut binder)?;
        let sql = format!(
            "SELECT COUNT(*)::bigint AS \"count\" FROM \"AIRun\" WHERE \"projectId\" = {project} \
             AND \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \"codeTaskId\" IS NULL \
             AND \"codeRepositoryId\" IS NULL{readable}"
        );
        let rows = fetch(self.pool, sql, binder.into_params()).await?;
        Ok(rows.first().map(|row| count_of(row, "count")).unwrap_or(0))
    }

    /// What the runs `run_ids` came to (`taskOutcome`), by run (`loadReviews`'s read).
    pub(crate) async fn outcomes_of(
        &self,
        run_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Value, Option<Value>)>, DbError> {
        let mut outcomes = HashMap::new();
        if run_ids.is_empty() {
            return Ok(outcomes);
        }
        let rows = fetch(
            self.pool,
            format!(
                "SELECT \"_id\", \"taskOutcome\", \"taskContext\" FROM \"AIRun\" WHERE \"projectId\" = $1 AND \
                 \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \"_id\" = ANY($2::uuid[])"
            ),
            vec![
                SqlParam::Uuid(self.project_id),
                SqlParam::UuidArray(run_ids.to_vec()),
            ],
        )
        .await?;
        for row in &rows {
            let (Ok(id), Ok(Some(outcome))) = (
                row.try_get::<Uuid, _>("_id"),
                row.try_get::<Option<Value>, _>("taskOutcome"),
            ) else {
                continue;
            };
            let context = row
                .try_get::<Option<Value>, _>("taskContext")
                .ok()
                .flatten();
            outcomes.insert(id, (outcome, context));
        }
        Ok(outcomes)
    }

    /// Whether the run `run_id` is one of the project's code-fix runs `reader` may read
    /// (`AIRunOutputReadFilter.applyToRunRow`).
    pub(crate) async fn is_readable_run(
        &self,
        run_id: Uuid,
        reader: &InteractionProps,
    ) -> Result<bool, DbError> {
        let mut binder = ParamBinder::new();
        let id = binder.push(SqlParam::Uuid(run_id));
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let readable = readable_clause("\"AIRun\"", reader, &mut binder)?;
        let sql = format!(
            "SELECT \"_id\" FROM \"AIRun\" WHERE \"_id\" = {id} AND \"projectId\" = {project} AND \
             \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL{readable} LIMIT 1"
        );
        Ok(!fetch(self.pool, sql, binder.into_params())
            .await?
            .is_empty())
    }

    /// The people `user_ids` names, by name or email (`CodeTaskThread.getPeople`).
    pub(crate) async fn people(&self, user_ids: &[Uuid]) -> Result<HashMap<Uuid, String>, DbError> {
        let ids: Vec<Uuid> = user_ids
            .iter()
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let mut people = HashMap::new();
        if ids.is_empty() {
            return Ok(people);
        }
        let rows = fetch(
            self.pool,
            "SELECT \"_id\", \"name\", \"email\" FROM \"User\" WHERE \"_id\" = ANY($1::uuid[]) \
             AND \"deletedAt\" IS NULL"
                .to_string(),
            vec![SqlParam::UuidArray(ids)],
        )
        .await?;
        for row in &rows {
            let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let name: Option<String> = row.try_get("name").ok().flatten();
            let email: Option<String> = row.try_get("email").ok().flatten();
            let shown = name
                .filter(|name| !name.is_empty())
                .or(email)
                .unwrap_or_default();
            people.insert(id, shown);
        }
        Ok(people)
    }
}

/// ` AND "createdAt" < <created_before>`, or nothing.
fn created_before_clause(
    created_before: Option<DateTime<Utc>>,
    binder: &mut ParamBinder,
) -> String {
    match created_before {
        Some(at) => {
            let at = binder.push(SqlParam::Timestamp(at));
            format!(" AND \"createdAt\" < {at}")
        }
        None => String::new(),
    }
}

/// ` AND <what the reader may read>`, or nothing.
fn readable_clause(
    alias: &str,
    reader: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    Ok(run_about_sql(alias, reader, binder)?
        .map(|readable| format!(" AND {readable}"))
        .unwrap_or_default())
}

/// The recipes the server runs itself, which are no task of Code's
/// (`CodeFixTaskTypeHelper.getServerRunTaskTypes`).
pub(crate) fn server_run_task_types() -> Vec<String> {
    ou_code_host::task_type::CodeFixTaskType::server_run_task_types()
        .into_iter()
        .map(|task_type| task_type.as_str().to_string())
        .collect()
}

/// The characters JavaScript's `trim` takes off (`TRIMMED_CHARACTERS`).
const TRIMMED_CHARACTERS: &str = "\u{09}\u{0a}\u{0b}\u{0c}\u{0d}\u{20}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";

/// A task's replies, as a list reads them (`CodeTaskRepliesRead`).
#[derive(Debug, Clone, Default)]
pub(crate) struct RepliesRead {
    pub(crate) count: i64,
    newest_id: Option<Uuid>,
    pub(crate) newest: Option<Turn>,
    pub(crate) last_activity_at: Option<DateTime<Utc>>,
}

/// What a task changed, over its turns (`CodeTaskChangeStatsJSON`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChangeStats {
    pub(crate) files: i64,
    pub(crate) additions: i64,
    pub(crate) deletions: i64,
}

/// A task's outcomes, as a list reads them (`CodeTaskOutcomesRead`).
#[derive(Debug, Clone, Default)]
pub(crate) struct OutcomesRead {
    pub(crate) changes: Option<ChangeStats>,
    pub(crate) last_reply: Option<String>,
}

/// What a repository's tasks are doing (`CodeRepositoryTaskStatsJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RepositoryStats {
    pub(crate) working: i64,
    pub(crate) waiting_for_you: i64,
    pub(crate) open_pull_requests: i64,
    pub(crate) task_count: i64,
    pub(crate) last_activity_at: Option<DateTime<Utc>>,
}

/// The columns a pull request is read with (`CODE_TASK_PULL_REQUEST_SELECT`).
const PULL_REQUEST_COLUMNS: &str = r#""_id", "aiRunId", "codeRepositoryId", "title", "pullRequestUrl", "pullRequestNumber"::bigint AS "pullRequestNumber", "pullRequestState", "headRefName", "createdAt", "productionStatus", "productionCheck", "productionSummary", "productionStatusAt", "deployedAt", "deployedVersion", "deployedCommitSha", "mergeCommitSha", "productionBaseline""#;

/// A pull request a turn opened.
#[derive(Debug, Clone, Default)]
pub(crate) struct PullRequest {
    pub(crate) id: Uuid,
    pub(crate) ai_run_id: Option<Uuid>,
    pub(crate) code_repository_id: Option<Uuid>,
    pub(crate) title: Option<String>,
    pub(crate) url: Option<String>,
    pub(crate) number: Option<i64>,
    pub(crate) state: Option<String>,
    pub(crate) head_ref_name: Option<String>,
    pub(crate) production_status: Option<String>,
    pub(crate) production_check: Option<String>,
    pub(crate) production_summary: Option<String>,
    pub(crate) production_status_at: Option<DateTime<Utc>>,
    pub(crate) deployed_at: Option<DateTime<Utc>>,
    pub(crate) deployed_version: Option<String>,
    pub(crate) deployed_commit_sha: Option<String>,
    pub(crate) merge_commit_sha: Option<String>,
    pub(crate) production_baseline: Option<Value>,
}

impl PullRequest {
    fn from_row(row: &SqlRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            ai_run_id: row.try_get("aiRunId")?,
            code_repository_id: row.try_get("codeRepositoryId")?,
            title: row.try_get("title")?,
            url: row.try_get("pullRequestUrl")?,
            number: row.try_get("pullRequestNumber")?,
            state: row.try_get("pullRequestState")?,
            head_ref_name: row.try_get("headRefName")?,
            production_status: row.try_get("productionStatus")?,
            production_check: row.try_get("productionCheck")?,
            production_summary: row.try_get("productionSummary")?,
            production_status_at: row.try_get("productionStatusAt")?,
            deployed_at: row.try_get("deployedAt")?,
            deployed_version: row.try_get("deployedVersion")?,
            deployed_commit_sha: row.try_get("deployedCommitSha")?,
            merge_commit_sha: row.try_get("mergeCommitSha")?,
            production_baseline: row.try_get("productionBaseline")?,
        })
    }

    /// Whether it is open: a pull request with no state is (`PullRequestState.Open`).
    pub(crate) fn is_open(&self) -> bool {
        self.state
            .as_deref()
            .filter(|state| !state.is_empty())
            .unwrap_or(OPEN)
            == OPEN
    }
}

/// An event of a run, as its steps are read from (`CODE_TASK_STEP_EVENT_SELECT`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Event {
    pub(crate) ai_run_id: Uuid,
    pub(crate) sequence: i64,
    pub(crate) event_type: String,
    pub(crate) tool_name: Option<String>,
    pub(crate) result_summary: Option<Value>,
    pub(crate) created_at: Option<DateTime<Utc>>,
}

impl Event {
    fn from_row(row: &SqlRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            ai_run_id: row.try_get("aiRunId")?,
            sequence: row.try_get::<Option<i64>, _>("sequence")?.unwrap_or(0),
            event_type: row
                .try_get::<Option<String>, _>("eventType")?
                .unwrap_or_default(),
            tool_name: row.try_get("toolName")?,
            result_summary: row.try_get("resultSummary")?,
            created_at: row.try_get("createdAt")?,
        })
    }
}

/// The task lists' filters (`CodeTaskListFilter`), by the bucket each task falls in.
pub(crate) const LIST_FILTERS: [&str; 6] = [
    "all",
    "inProgress",
    "waitingForYou",
    "pullRequestOpen",
    "failed",
    "done",
];

/// What a task list is held to (`CodeTaskListScopeFacts`).
pub(crate) struct ListScope<'a> {
    pub(crate) reader: &'a InteractionProps,
    pub(crate) repository_ids: Vec<Uuid>,
    pub(crate) include_without_repository: bool,
    pub(crate) is_production_reviews: bool,
    pub(crate) search: String,
}

impl Runs<'_> {
    /// `CodeTaskListQuery.getBucketedTasks`: the statement each later statement reads its
    /// tasks from, with each task's bucket.
    fn bucketed(&self, scope: &ListScope<'_>, binder: &mut ParamBinder) -> Result<String, DbError> {
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let mut repository = Vec::new();
        if !scope.repository_ids.is_empty() {
            let ids = binder.push(SqlParam::UuidArray(scope.repository_ids.clone()));
            repository.push(format!("\"codeRepositoryId\" = ANY({ids}::uuid[])"));
        }
        if scope.include_without_repository {
            repository.push("\"codeRepositoryId\" IS NULL".to_string());
        }
        let mut conditions = vec![
            format!("\"projectId\" = {project}"),
            format!("\"runType\" = '{CODE_FIX}'"),
            "\"deletedAt\" IS NULL".to_string(),
            "\"codeTaskId\" IS NULL".to_string(),
            if repository.is_empty() {
                "false".to_string()
            } else {
                format!("({})", repository.join(" OR "))
            },
        ];
        if scope.is_production_reviews {
            let review = binder.push(SqlParam::Text(PRODUCTION_REVIEW.to_string()));
            conditions.push(format!("\"codeFixTaskType\" = {review}"));
        } else {
            let types = binder.push(SqlParam::TextArray(server_run_task_types()));
            conditions.push(format!(
                "(\"codeFixTaskType\" IS NULL OR \"codeFixTaskType\" <> ALL({types}::text[]))"
            ));
        }
        if let Some(readable) = run_about_sql("\"AIRun\"", scope.reader, binder)? {
            conditions.push(readable);
        }
        if !scope.search.is_empty() {
            let pattern = binder.push(SqlParam::Text(format!("%{}%", escape_like(&scope.search))));
            let title = format!("\"title\" ILIKE {pattern}");
            conditions.push(match read_task_number(&scope.search) {
                Some(number) => {
                    let number = binder.push(SqlParam::I64(number));
                    format!("({title} OR \"taskNumber\" = {number})")
                }
                None => title,
            });
        }
        let working = binder.push(SqlParam::TextArray(
            WORKING_STATUSES.iter().map(ToString::to_string).collect(),
        ));
        let open = binder.push(SqlParam::Text(OPEN.to_string()));
        Ok(format!(
            "WITH \"task\" AS (SELECT \"_id\", \"createdAt\" FROM \"AIRun\" WHERE {}), \"latest\" \
             AS (SELECT DISTINCT ON (COALESCE(\"codeTaskId\", \"_id\")) COALESCE(\"codeTaskId\", \
             \"_id\") AS \"taskId\", \"status\", \"needsUserInput\" FROM \"AIRun\" WHERE \
             \"projectId\" = {project} AND \"runType\" = '{CODE_FIX}' AND \"deletedAt\" IS NULL AND \
             COALESCE(\"codeTaskId\", \"_id\") IN (SELECT \"_id\" FROM \"task\") ORDER BY \
             COALESCE(\"codeTaskId\", \"_id\"), \"createdAt\" DESC), \"bucketed\" AS (SELECT \
             \"task\".\"_id\", \"task\".\"createdAt\", CASE WHEN \"latest\".\"status\" = \
             ANY({working}::text[]) THEN 'inProgress' WHEN \"latest\".\"status\" = 'Completed' AND \
             \"latest\".\"needsUserInput\" = true THEN 'waitingForYou' WHEN EXISTS (SELECT 1 FROM \
             \"AIAgentTaskPullRequest\" AS \"pullRequest\" JOIN \"AIRun\" AS \"turn\" ON \
             \"turn\".\"_id\" = \"pullRequest\".\"aiRunId\" WHERE \"pullRequest\".\"deletedAt\" IS \
             NULL AND COALESCE(\"pullRequest\".\"pullRequestState\", {open}) = {open} AND \
             COALESCE(\"turn\".\"codeTaskId\", \"turn\".\"_id\") = \"task\".\"_id\") THEN \
             'pullRequestOpen' WHEN \"latest\".\"status\" = ANY(ARRAY['Error', 'Stale']) THEN \
             'failed' ELSE 'done' END AS \"bucket\" FROM \"task\" LEFT JOIN \"latest\" ON \
             \"latest\".\"taskId\" = \"task\".\"_id\")",
            conditions.join(" AND ")
        ))
    }

    /// `CodeTaskListQuery.readCounts`: how many tasks fall in each bucket, and in all.
    pub(crate) async fn list_counts(
        &self,
        scope: &ListScope<'_>,
    ) -> Result<HashMap<&'static str, i64>, DbError> {
        let mut binder = ParamBinder::new();
        let bucketed = self.bucketed(scope, &mut binder)?;
        let sql = format!(
            "{bucketed} SELECT \"bucket\", COUNT(*)::bigint AS \"count\" FROM \"bucketed\" GROUP \
             BY \"bucket\""
        );
        let mut counts: HashMap<&'static str, i64> =
            LIST_FILTERS.iter().map(|filter| (*filter, 0)).collect();
        for row in fetch(self.pool, sql, binder.into_params()).await? {
            let bucket: Option<String> = row.try_get("bucket").ok().flatten();
            let Some(filter) = LIST_FILTERS
                .iter()
                .find(|filter| Some(**filter) == bucket.as_deref() && **filter != "all")
            else {
                continue;
            };
            let count = count_of(&row, "count");
            *counts.entry(filter).or_insert(0) += count;
            *counts.entry("all").or_insert(0) += count;
        }
        Ok(counts)
    }

    /// `CodeTaskListQuery.readPage`: the ids of a page of the tasks in `filter`'s bucket.
    pub(crate) async fn list_page(
        &self,
        scope: &ListScope<'_>,
        filter: &str,
        limit: i64,
        skip: i64,
    ) -> Result<Vec<Uuid>, DbError> {
        let mut binder = ParamBinder::new();
        let bucketed = self.bucketed(scope, &mut binder)?;
        let filtered = if filter == "all" {
            String::new()
        } else {
            let bucket = binder.push(SqlParam::Text(filter.to_string()));
            format!(" WHERE \"bucket\" = {bucket}")
        };
        let limit = binder.push(SqlParam::I64(limit.max(1)));
        let skip = binder.push(SqlParam::I64(skip.max(0)));
        let sql = format!(
            "{bucketed} SELECT \"_id\" FROM \"bucketed\"{filtered} ORDER BY \"createdAt\" DESC, \
             \"_id\" DESC LIMIT {limit} OFFSET {skip}"
        );
        Ok(fetch(self.pool, sql, binder.into_params())
            .await?
            .iter()
            .filter_map(|row| row.try_get::<Uuid, _>("_id").ok())
            .collect())
    }

    /// The unfiltered list: a page of the scope's tasks, newest first, and how many there are.
    pub(crate) async fn list_unfiltered(
        &self,
        scope: &ListScope<'_>,
        limit: i64,
        skip: i64,
    ) -> Result<(Vec<Turn>, i64), DbError> {
        let mut binder = ParamBinder::new();
        let conditions = self.scope_conditions(scope, &mut binder)?;
        let limit = binder.push(SqlParam::I64(limit.max(1)));
        let skip = binder.push(SqlParam::I64(skip.max(0)));
        let page = format!(
            "SELECT {TURN_COLUMNS} FROM \"AIRun\" WHERE {conditions} ORDER BY \"createdAt\" DESC, \
             \"_id\" ASC LIMIT {limit} OFFSET {skip}"
        );
        let tasks = fetch_turns(self.pool, page, binder.into_params()).await?;
        let mut binder = ParamBinder::new();
        let conditions = self.scope_conditions(scope, &mut binder)?;
        let count =
            format!("SELECT COUNT(*)::bigint AS \"count\" FROM \"AIRun\" WHERE {conditions}");
        let rows = fetch(self.pool, count, binder.into_params()).await?;
        Ok((
            tasks,
            rows.first().map(|row| count_of(row, "count")).unwrap_or(0),
        ))
    }

    /// The tasks of a list's scope, as conditions on `"AIRun"`.
    fn scope_conditions(
        &self,
        scope: &ListScope<'_>,
        binder: &mut ParamBinder,
    ) -> Result<String, DbError> {
        let project = binder.push(SqlParam::Uuid(self.project_id));
        let mut repository = Vec::new();
        if !scope.repository_ids.is_empty() {
            let ids = binder.push(SqlParam::UuidArray(scope.repository_ids.clone()));
            repository.push(format!("\"codeRepositoryId\" = ANY({ids}::uuid[])"));
        }
        if scope.include_without_repository {
            repository.push("\"codeRepositoryId\" IS NULL".to_string());
        }
        let mut conditions = vec![
            format!("\"projectId\" = {project}"),
            format!("\"runType\" = '{CODE_FIX}'"),
            "\"deletedAt\" IS NULL".to_string(),
            "\"codeTaskId\" IS NULL".to_string(),
            if repository.is_empty() {
                "false".to_string()
            } else {
                format!("({})", repository.join(" OR "))
            },
        ];
        if scope.is_production_reviews {
            let review = binder.push(SqlParam::Text(PRODUCTION_REVIEW.to_string()));
            conditions.push(format!("\"codeFixTaskType\" = {review}"));
        } else {
            let types = binder.push(SqlParam::TextArray(server_run_task_types()));
            conditions.push(format!(
                "(\"codeFixTaskType\" IS NULL OR \"codeFixTaskType\" <> ALL({types}::text[]))"
            ));
        }
        if let Some(readable) = run_about_sql("\"AIRun\"", scope.reader, binder)? {
            conditions.push(readable);
        }
        Ok(conditions.join(" AND "))
    }
}

/// `CodeTaskListQuery.escapeLike`.
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// `CodeTaskListQuery.readTaskNumber`: the task number a search names, as `#12` or `12`.
fn read_task_number(search: &str) -> Option<i64> {
    let text = search.strip_prefix('#').unwrap_or(search);
    if text.is_empty() || text.len() > 9 || !text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
#[path = "reads_tests.rs"]
mod reads_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_names_a_task_by_its_number() {
        assert_eq!(read_task_number("#12"), Some(12));
        assert_eq!(read_task_number("12"), Some(12));
        assert_eq!(read_task_number("1234567890"), None);
        assert_eq!(read_task_number("#"), None);
        assert_eq!(read_task_number("12a"), None);
        assert_eq!(escape_like("50%_a\\b"), "50\\%\\_a\\\\b");
    }
}

#[cfg(test)]
#[path = "reads_coverage_tests.rs"]
mod coverage_tests;
