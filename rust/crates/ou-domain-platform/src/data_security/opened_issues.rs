//! What an issue that opens starts, kept with it until it is done: its security case, its alert,
//! its incident and its store's risk ([`super::integrations::start_elsewhere`], #18740), the email
//! to its store's owners ([`super::ai::owner_notice`]) and OneUptime AI's work on it (#18835).
//!
//! The transaction that opens an issue queues a job for each: one with what all that open on a
//! store together start elsewhere, one with their owners' email, and one of OneUptime AI's for
//! each issue. They run once the store is evaluated, whatever the evaluation does next; a server
//! that stops before that leaves them to run by themselves a minute later. A job that could not
//! do everything is tried again for a quarter of an hour, and does nothing twice. An issue that is
//! no longer open when its job runs starts nothing.
//!
//! While the server opens no alerts or incidents by itself, a job of its own looks again at the
//! issues that are to have one, until it does (#20674).
//!
//! An issue that is open and becomes worse starts the same, but for the owners' email, which went
//! when it opened: a bucket that was public before a scan found card numbers in it opens a Low
//! issue, and the scan makes it Critical (#20437). When it opened is kept on it: one that gets
//! better and worse again while it is open has the case and the alert it had.

use super::feed::{write_issue_line, IssueLine, RED_500};
use super::integrations::{held_back, start_elsewhere, OpenedOnStore};
use super::issue_alerts::{self, ClosedIssue, IssuesClosed};
use super::jobs::{ai_evaluation_job, ai_evaluation_name, EMAIL_OWNERS_JOB};
use super::reconciler::status;
use super::risk::{Sensitivity, Severity};
use super::settings::settings_of;
use crate::security_case_follow_ups::queue_on;
use crate::security_data_hooks::common::{id_of, text_of};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::automatic_records::HELD_BACK_FOR;
use ou_db_pg::job_with_record::{let_go, JobWithRecord};
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, PgRow, PostgresErrorTranslator};
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::queues::QueueName;
use ou_workers::JOB_BACKOFF_DELAY_FIELD;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use uuid::Uuid;

/// Does what the issues that opened on a store owe elsewhere.
pub const ISSUES_OPENED_JOB: &str = "DataSecurity:IssuesOpened";

/// When the jobs run if nobody lets them go: longer than a store's evaluation takes.
const HELD_FOR: Duration = Duration::from_secs(60);
/// How long a job waits before its second try, and twice as long before each one after.
pub(super) const TRIED_AGAIN_AFTER_MS: u64 = 60_000;
/// The most issues of one job: a store has one for each check.
pub(super) const MOST_ISSUES: i32 = 100;

/// Issues that opened on a store, or became worse, as their job is told of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuesOpened {
    /// The project.
    pub project_id: Uuid,
    /// The store.
    pub data_store_id: Uuid,
    /// How sensitive the evaluation that opened them found it.
    pub sensitivity: String,
    /// When the first of them opened, or became worse.
    pub opened_at: DateTime<Utc>,
    /// The issues.
    pub issue_ids: Vec<Uuid>,
}

fn job_name(data_store_id: Uuid) -> String {
    format!("data-security-issues-opened-{data_store_id}")
}

fn held_back_job_name(data_store_id: Uuid) -> String {
    format!("data-security-issues-held-back-{data_store_id}")
}

fn owners_job_name(data_store_id: Uuid) -> String {
    format!("data-security-owner-notice-{data_store_id}")
}

impl IssuesOpened {
    /// Queues the job of `name` that has what these start elsewhere, `held_for` a time. It gathers
    /// those of a later one of its name.
    async fn queue_on(
        &self,
        connection: &mut PgConnection,
        name: &str,
        idempotency_key: String,
        held_for: Duration,
    ) -> Result<(), sqlx::Error> {
        let mut payload = json!({ "jobName": name, "data": self });
        payload[JOB_BACKOFF_DELAY_FIELD] = json!(TRIED_AGAIN_AFTER_MS);
        let job = JobWithRecord {
            queue: QueueName::Worker.as_str(),
            idempotency_key,
            payload,
            held_for,
        };
        job.gather_on(connection, &["data", "issueIds"], MOST_ISSUES)
            .await
    }

    /// Has another job look at `issue_ids` of these later.
    async fn look_again_at(&self, pool: &PgPool, issue_ids: Vec<Uuid>) -> Result<(), sqlx::Error> {
        if issue_ids.is_empty() {
            return Ok(());
        }
        let later = Self {
            issue_ids,
            ..self.clone()
        };
        let name = held_back_job_name(self.data_store_id);
        let mut connection = pool.acquire().await?;
        later
            .queue_on(&mut connection, ISSUES_OPENED_JOB, name, HELD_BACK_FOR)
            .await
    }
}

/// Queues the jobs of an issue in the transaction that opens it, or that makes an open one worse.
#[derive(Debug, Clone, Copy)]
pub(super) struct StartsWithIssue {
    pub(super) project_id: Uuid,
    pub(super) data_store_id: Uuid,
    pub(super) sensitivity: Sensitivity,
    /// Whether the store's owners are emailed about it when it opens.
    pub(super) tells_owners: bool,
    /// Whether OneUptime AI works on it.
    pub(super) is_ai_working: bool,
}

impl StartsWithIssue {
    /// Queues the jobs of an issue that opens, or became worse, `at`.
    async fn queue_on(
        &self,
        connection: &mut PgConnection,
        issue_id: Uuid,
        opens: bool,
        at: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let opened = IssuesOpened {
            project_id: self.project_id,
            data_store_id: self.data_store_id,
            sensitivity: self.sensitivity.as_str().to_string(),
            opened_at: at,
            issue_ids: vec![issue_id],
        };
        let mut gathered = vec![(ISSUES_OPENED_JOB, job_name(self.data_store_id))];
        if opens && self.tells_owners {
            gathered.push((EMAIL_OWNERS_JOB, owners_job_name(self.data_store_id)));
        }
        for (name, idempotency_key) in gathered {
            opened
                .queue_on(connection, name, idempotency_key, HELD_FOR)
                .await?;
        }
        if self.is_ai_working {
            let job = ai_evaluation_job(self.project_id, issue_id, HELD_FOR);
            queue_on(connection, &[job]).await?;
        }
        Ok(())
    }
}

/// Notes on an issue that it opened `at`.
async fn note_opening(
    connection: &mut PgConnection,
    issue_id: Uuid,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "DataSecurityIssue" SET "openedAt" = $2 WHERE "_id" = $1"#)
        .bind(issue_id)
        .bind(at)
        .execute(connection)
        .await
        .map(drop)
}

/// Now, to the millisecond, as an email's longest wait is counted from it.
fn now() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now)
}

fn is_open(issue: &PgRow) -> bool {
    text_of(issue, "status") == Some(status::OPEN)
}

fn id_of_issue(issue: &PgRow) -> Result<Uuid, DbError> {
    id_of(issue, "_id")
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| DbError::Database("The issue has no id.".to_string()))
}

fn not_written(error: &sqlx::Error) -> DbError {
    PostgresErrorTranslator::translate_sqlx(error, Some("DataSecurityIssue"))
}

#[async_trait]
impl WritesWithRecord for StartsWithIssue {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "status", "severity"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        issue: &PgRow,
    ) -> Result<(), DbError> {
        let severity_of = |row: &PgRow| text_of(row, "severity").and_then(Severity::parse);
        let opens = !is_open(before);
        let is_worse = severity_of(issue) > severity_of(before);
        // One that a person accepted, or closed, in the meantime starts nothing.
        if !is_open(issue) || !(opens || is_worse) {
            return Ok(());
        }
        let issue_id = id_of_issue(issue)?;
        let at = now();
        let written = async {
            if opens {
                note_opening(connection, issue_id, at).await?;
            }
            self.queue_on(connection, issue_id, opens, at).await
        };
        written.await.map_err(|error| not_written(&error))
    }
}

/// Written with an issue that a person opens again, which starts nothing by itself: what it
/// started before is not of this opening, so it starts it when it becomes worse.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OpenedByPerson;

#[async_trait]
impl WritesWithRecord for OpenedByPerson {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "status"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        issue: &PgRow,
    ) -> Result<(), DbError> {
        if !is_open(issue) || is_open(before) {
            return Ok(());
        }
        note_opening(connection, id_of_issue(issue)?, now())
            .await
            .map_err(|error| not_written(&error))
    }
}

/// Lets the jobs of `issues`, which opened on a store or became worse, run now, as the store is
/// evaluated.
pub(super) async fn start(pool: &PgPool, data_store_id: Uuid, issues: &[Uuid]) {
    if issues.is_empty() {
        return;
    }
    let mut names = vec![job_name(data_store_id), owners_job_name(data_store_id)];
    names.extend(issues.iter().copied().map(ai_evaluation_name));
    if let Err(error) = let_go(pool, QueueName::Worker.as_str(), &names).await {
        tracing::warn!("DataSecurity: what the new issues of store {data_store_id} start waits for a minute: {error}");
    }
}

type OpenRow = (
    Uuid,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<DateTime<Utc>>,
);

/// Those of the issues that opened on a store, or became worse, that are open still, while the
/// store is there. It is as sensitive as `sensitivity` says, or as its row does.
pub(super) async fn read_open(
    pool: &PgPool,
    (project_id, data_store_id): (Uuid, Uuid),
    issue_ids: &[Uuid],
    sensitivity: Option<Sensitivity>,
) -> Result<Vec<OpenedOnStore>, sqlx::Error> {
    let rows: Vec<OpenRow> = sqlx::query_as(
        r#"SELECT issue."_id", issue."checkId", issue."title", issue."severity",
                  store."name", store."storeKey",
                  COALESCE(NULLIF(store."sensitivityOverride", ''), store."sensitivity"),
                  store."cloudResourceId", store."databaseServerId", store."serviceId",
                  issue."openedAt"
           FROM "DataSecurityIssue" issue
           JOIN "DataStore" store ON store."_id" = issue."dataStoreId"
           WHERE issue."projectId" = $1 AND issue."dataStoreId" = $2 AND issue."_id" = ANY($3)
             AND issue."status" = $4 AND issue."deletedAt" IS NULL AND store."deletedAt" IS NULL
           ORDER BY issue."createdAt", issue."_id""#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .bind(issue_ids)
    .bind(status::OPEN)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                issue_id,
                check,
                title,
                severity,
                name,
                key,
                held,
                cloud_resource,
                server,
                service,
                opened_at,
            )| {
                OpenedOnStore {
                    issue_id,
                    check_id: check.unwrap_or_default(),
                    title: title.unwrap_or_default(),
                    severity: severity
                        .as_deref()
                        .and_then(Severity::parse)
                        .unwrap_or(Severity::Low),
                    data_store_id,
                    data_store_name: name.unwrap_or_default(),
                    data_store_key: key.unwrap_or_default(),
                    sensitivity: sensitivity
                        .or_else(|| Sensitivity::parse(&held?))
                        .unwrap_or_default(),
                    cloud_resource_id: cloud_resource,
                    database_server_id: server,
                    service_id: service,
                    opened_at,
                }
            },
        )
        .collect())
}

/// Runs the job: how many of the issues are open still, and have what they owe elsewhere, but for
/// an alert or an incident that is held back.
///
/// # Errors
///
/// What could not be written, when the job is to be tried again. On its last try the timelines of
/// the issues say it too.
pub(super) async fn run(
    deps: &ExecutorDeps,
    opened: &IssuesOpened,
    is_last_try: bool,
) -> Result<usize, String> {
    let project_id = opened.project_id;
    let store = (project_id, opened.data_store_id);
    let sensitivity = Sensitivity::parse(&opened.sensitivity);
    let issues = read_open(&deps.pool, store, &opened.issue_ids, sensitivity)
        .await
        .map_err(|error| error.to_string())?;
    let mut started = Ok(());
    if !issues.is_empty() {
        let settings = settings_of(&deps.service, &deps.pool, project_id).await?;
        opened
            .look_again_at(&deps.pool, held_back(deps, &settings, &issues))
            .await
            .map_err(|error| error.to_string())?;
        started = start_elsewhere(deps, project_id, &settings, &issues, opened.opened_at).await;
    }
    if let (Err(not_started), true) = (&started, is_last_try) {
        for (issue_id, event_type, markdown) in not_started.lines() {
            let line = IssueLine {
                event_type,
                color: RED_500,
                markdown,
            };
            write_issue_line(&deps.service, project_id, issue_id, line, None).await;
        }
    }
    // One that closed meanwhile had no alert yet that could end with it.
    let closed = opened.issue_ids.iter().map(|&issue_id| ClosedIssue {
        issue_id,
        why: "it closed while its alert was being raised".to_string(),
    });
    let closed = IssuesClosed {
        project_id,
        issues: closed.collect(),
    };
    let ended = issue_alerts::run(&deps.service, &deps.pool, &closed, is_last_try).await;
    started.map_err(|not_started| not_started.to_string())?;
    ended?;
    Ok(issues.len())
}
