//! What an issue that opens owes elsewhere in OneUptime, kept with it until it is done: its
//! security case, its alert, its incident and its store's risk
//! ([`super::integrations::start_elsewhere`], #18740).
//!
//! The transaction that opens an issue queues a job for it, one for all that open on a store
//! together. The job runs once the store is evaluated, whatever the evaluation does next; a
//! server that stops before that leaves it to run by itself a minute later. A job that could not
//! write everything is tried again for a quarter of an hour, and writes nothing twice. An issue
//! that is no longer open when its job runs starts nothing.

use super::integrations::{start_elsewhere, OpenedOnStore};
use super::reconciler::status;
use super::risk::{Sensitivity, Severity};
use super::settings::settings_of;
use crate::security_data_hooks::common::id_of;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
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

/// When the job runs if nobody lets it go: longer than a store's evaluation takes.
const HELD_FOR: Duration = Duration::from_secs(60);
/// How long the job waits before its second try, and twice as long before each one after.
const TRIED_AGAIN_AFTER_MS: u64 = 60_000;
/// The most issues of one job: a store has one for each check.
const MOST_ISSUES: i32 = 100;

/// Issues that opened on a store, as their job is told of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuesOpened {
    /// The project.
    pub project_id: Uuid,
    /// The store.
    pub data_store_id: Uuid,
    /// How sensitive the evaluation that opened them found it.
    pub sensitivity: String,
    /// When the first of them opened.
    pub opened_at: DateTime<Utc>,
    /// The issues.
    pub issue_ids: Vec<Uuid>,
}

fn job_name(data_store_id: Uuid) -> String {
    format!("data-security-issues-opened-{data_store_id}")
}

/// Queues the job of an issue in the transaction that opens the issue.
#[derive(Debug, Clone, Copy)]
pub(super) struct OwedElsewhere {
    pub(super) project_id: Uuid,
    pub(super) data_store_id: Uuid,
    pub(super) sensitivity: Sensitivity,
}

#[async_trait]
impl WritesWithRecord for OwedElsewhere {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        issue: &PgRow,
    ) -> Result<(), DbError> {
        let issue_id = id_of(issue, "_id")
            .and_then(|id| Uuid::parse_str(&id).ok())
            .ok_or_else(|| DbError::Database("The issue has no id.".to_string()))?;
        let opened = IssuesOpened {
            project_id: self.project_id,
            data_store_id: self.data_store_id,
            sensitivity: self.sensitivity.as_str().to_string(),
            opened_at: Utc::now(),
            issue_ids: vec![issue_id],
        };
        let mut payload = json!({ "jobName": ISSUES_OPENED_JOB, "data": opened });
        payload[JOB_BACKOFF_DELAY_FIELD] = json!(TRIED_AGAIN_AFTER_MS);
        let job = JobWithRecord {
            queue: QueueName::Worker.as_str(),
            idempotency_key: job_name(self.data_store_id),
            payload,
            held_for: HELD_FOR,
        };
        job.gather_on(connection, &["data", "issueIds"], MOST_ISSUES)
            .await
            .map_err(|error| {
                PostgresErrorTranslator::translate_sqlx(&error, Some("DataSecurityIssue"))
            })
    }
}

/// Lets the job of the issues that opened on a store run now, as the store is evaluated.
pub(super) async fn start(pool: &PgPool, data_store_id: Uuid) {
    let job = JobWithRecord {
        queue: QueueName::Worker.as_str(),
        idempotency_key: job_name(data_store_id),
        payload: json!({}),
        held_for: Duration::ZERO,
    };
    if let Err(error) = job.let_go(pool).await {
        tracing::warn!("DataSecurity: what the new issues of store {data_store_id} start elsewhere waits for a minute: {error}");
    }
}

type OpenRow = (
    Uuid,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
);

/// The issues that are open still, on a store that is there still.
async fn read_open(
    pool: &PgPool,
    opened: &IssuesOpened,
) -> Result<Vec<OpenedOnStore>, sqlx::Error> {
    let rows: Vec<OpenRow> = sqlx::query_as(
        r#"SELECT issue."_id", issue."checkId", issue."title", issue."severity",
                  store."name", store."storeKey",
                  store."cloudResourceId", store."databaseServerId", store."serviceId"
           FROM "DataSecurityIssue" issue
           JOIN "DataStore" store ON store."_id" = issue."dataStoreId"
           WHERE issue."projectId" = $1 AND issue."dataStoreId" = $2 AND issue."_id" = ANY($3)
             AND issue."status" = $4 AND issue."deletedAt" IS NULL AND store."deletedAt" IS NULL
           ORDER BY issue."createdAt", issue."_id""#,
    )
    .bind(opened.project_id)
    .bind(opened.data_store_id)
    .bind(&opened.issue_ids)
    .bind(status::OPEN)
    .fetch_all(pool)
    .await?;
    let sensitivity = Sensitivity::parse(&opened.sensitivity).unwrap_or_default();
    Ok(rows
        .into_iter()
        .map(
            |(issue_id, check, title, severity, name, key, cloud_resource, server, service)| {
                OpenedOnStore {
                    issue_id,
                    check_id: check.unwrap_or_default(),
                    title: title.unwrap_or_default(),
                    severity: severity
                        .as_deref()
                        .and_then(Severity::parse)
                        .unwrap_or(Severity::Low),
                    data_store_id: opened.data_store_id,
                    data_store_name: name.unwrap_or_default(),
                    data_store_key: key.unwrap_or_default(),
                    sensitivity,
                    cloud_resource_id: cloud_resource,
                    database_server_id: server,
                    service_id: service,
                }
            },
        )
        .collect())
}

/// Runs the job: how many of the issues are open still, and have what they owe.
///
/// # Errors
///
/// What could not be written, when the job is to be tried again.
pub(super) async fn run(deps: &ExecutorDeps, opened: &IssuesOpened) -> Result<usize, String> {
    let issues = read_open(&deps.pool, opened)
        .await
        .map_err(|error| error.to_string())?;
    if issues.is_empty() {
        return Ok(0);
    }
    let settings = settings_of(&deps.service, &deps.pool, opened.project_id).await?;
    start_elsewhere(
        deps,
        opened.project_id,
        &settings,
        &issues,
        opened.opened_at,
    )
    .await?;
    Ok(issues.len())
}
