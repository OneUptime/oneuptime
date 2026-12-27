//! What an investigation of a data alert is told before its first question (Node's
//! `DataAlertContext.ts`, at `9d77202ce4e`).
//!
//! A data alert is most often explained by what is next to it, so its investigation starts there:
//!
//! - the table: fresh or late, and its open alerts;
//! - the alert this one is a consequence of;
//! - the services seen writing the table, with their failed writes, their deploys and their other
//!   changes from the day before the alert to the hour after;
//! - its lineage, and where a column that a check reads comes from and goes
//!   (`lineage/investigated_alert.rs`);
//! - the columns of the table that changed;
//! - the runs of each pipeline that writes it since the day before, or that none came.
//!
//! For an alert on a pipeline: its runs, and the tables it reads and writes.
//!
//! Everyone who may see the alert reads the investigation's report, so all of it is read for all
//! of them (`ReadScope::for_audience`): a table, a pipeline or a service that an owner or a
//! label sets apart from one of them is neither named nor counted, beside the alert's own, and of
//! a private alert upstream only that it is there is said.
//!
//! What cannot be read is logged and left out. That the deploys could not be read is said:
//! somebody who is told of none rules them out.

use crate::data_observability::alert_explanation::change_events_statement;
use crate::data_observability::lineage::alert::AlertRow;
use crate::data_observability::lineage::answer::{clip, describe_duration};
use crate::data_observability::lineage::readable::{keep_readable_writes, ScopeReadable};
use crate::data_observability::lineage::reader::EdgeRow;
use crate::data_observability::lineage::{investigated_alert, LineageDesk};
use crate::data_observability::read_scope::{db, iso, ReadScope};
use crate::data_observability::table_answer::table_in_words;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{parse_datetime_value, ClickHouseClient, QuerySettings};
use ou_db_pg::read_audience_reader::read_readable_ids;
use ou_db_pg::{DbError, PgService, ReadAudience};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

const HEADING: &str = "\n\n## Data Observability: this is a data alert";
const WHAT_EXPLAINS_IT: &str = "A data alert is most often explained by what is next to it: a failed or missing run of a pipeline that writes the table, a writer service whose writes started failing or that was deployed shortly before, or a table upstream that went stale first. Name the run, deploy or upstream table behind it when these facts show one.";
/// The same words whether anything is left out or not: they tell nobody that something is set
/// apart, only that it would not be named.
const WHAT_IS_NAMED: &str = "- The tables, pipelines and services named below are the ones everyone who may see this alert may read: its own, and those no owner or label sets apart from any of them. Any other is left out, never named or counted.";

const HOURS_BEFORE: i64 = 24;
const HOURS_AFTER: i64 = 1;
/// The most rows read of the pipelines that write a table: one for each table each of them reads.
const MAX_WRITE_ROWS: i64 = 200;
const MAX_PIPELINES: usize = 10;
const MAX_RUNS_PER_PIPELINE: i64 = 5;
/// The most services read that write a table, of which the readers' few are told.
const MAX_WRITER_ROWS: i64 = 50;
const MAX_WRITERS: usize = 5;
const MAX_CHANGES: usize = 10;
const MAX_TITLE_LENGTH: usize = 200;
const MAX_ERROR_LENGTH: usize = 300;

const COLUMN_EVENTS: [&str; 5] = [
    "ColumnAdded",
    "ColumnRemoved",
    "ColumnRenamed",
    "ColumnTypeChanged",
    "ColumnNullabilityChanged",
];

/// What an investigation's facts are read with.
#[derive(Debug, Clone, Copy)]
pub struct Reads<'a> {
    /// Reads records for whoever may see the alert.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// The telemetry, with the deploys.
    pub clickhouse: &'a ClickHouseClient,
}

/// The section about the data of the alert `alert_id`, for everyone in `audience`, who are those
/// who may see it; empty for an alert that is about no data.
pub async fn describe(
    reads: Reads<'_>,
    audience: &ReadAudience,
    alert_id: Uuid,
    now: DateTime<Utc>,
) -> Result<String, DbError> {
    type AlertColumns = (
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        DateTime<Utc>,
    );
    let found: Option<AlertColumns> = sqlx::query_as(
        r#"SELECT d."dataAssetId", d."dataPipelineId", d."dataStoreId", d."causeAlertId", a."createdAt"
           FROM "DataAlert" d
           INNER JOIN "Alert" a ON a."_id" = d."alertId" AND a."deletedAt" IS NULL
           WHERE d."projectId" = $1 AND d."alertId" = $2 AND d."deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(audience.project_id)
    .bind(alert_id)
    .fetch_optional(reads.pool)
    .await
    .map_err(db)?;
    let Some((data_asset_id, data_pipeline_id, data_store_id, cause_alert_id, created_at)) = found
    else {
        return Ok(String::new());
    };
    let props = audience.read_props();
    let scope = ReadScope::for_audience(audience, &props)?;
    let alert = DataAlert {
        reads,
        audience,
        scope: &scope,
        own: AlertRow {
            alert_id,
            data_asset_id,
            data_pipeline_id,
            data_store_id,
            cause_alert_id,
        },
        since: created_at - Duration::hours(HOURS_BEFORE),
        until: created_at + Duration::hours(HOURS_AFTER),
        now,
    };
    Ok(alert.in_words().await.join("\n"))
}

/// An investigated data alert, and what is next to it.
struct DataAlert<'a> {
    reads: Reads<'a>,
    audience: &'a ReadAudience,
    /// What all of them may read of the project's data, and the alert's own table or pipeline
    /// whatever sets it apart: the audience names it.
    scope: &'a ReadScope<'a>,
    own: AlertRow,
    /// The time whose runs, deploys and changes are told.
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    now: DateTime<Utc>,
}

impl DataAlert<'_> {
    async fn in_words(&self) -> Vec<String> {
        let opening = [HEADING, WHAT_EXPLAINS_IT, WHAT_IS_NAMED];
        let mut lines = Vec::from(opening.map(str::to_string));
        if let Some(cause) = self.own.cause_alert_id {
            let cause = self.cause(cause).await;
            lines.extend(self.or_nothing(cause, "the alert it is a consequence of"));
        }
        let lineage = self.or_nothing(self.lineage().await, "its lineage");
        if let Some(table) = self.own.data_asset_id {
            lines.extend(self.or_nothing(self.table(table).await, "its table"));
            let writers = self.writers(table).await;
            lines.extend(self.or_nothing(writers, "the services that write its table"));
            lines.extend(lineage);
            let columns = self.changed_columns(table).await;
            lines.extend(self.or_nothing(columns, "the changed columns of its table"));
            lines.extend(self.runs().await);
        } else {
            lines.extend(self.runs().await);
            lines.extend(lineage);
        }
        lines
    }

    /// What was read, or, when it could not be, nothing: the investigation goes on without it.
    fn or_nothing<T: Default>(&self, read: Result<T, DbError>, what: &str) -> T {
        read.unwrap_or_else(|error| {
            tracing::error!(
                alert_id = %self.own.alert_id,
                "AI: could not read {what} of a data alert; investigating it without: {error}"
            );
            T::default()
        })
    }

    /// The alert this one is a consequence of, as this one's own feed names it to all its readers.
    async fn cause(&self, cause_id: Uuid) -> Result<Option<String>, DbError> {
        type CauseColumns = (
            Option<String>,
            Option<String>,
            DateTime<Utc>,
            Option<bool>,
            Option<String>,
        );
        let cause: Option<CauseColumns> = sqlx::query_as(
            r#"SELECT a."title", a."alertNumberWithPrefix", a."createdAt", a."isPrivate", s."name"
               FROM "Alert" a
               LEFT JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
               WHERE a."projectId" = $1 AND a."_id" = $2 AND a."deletedAt" IS NULL"#,
        )
        .bind(self.audience.project_id)
        .bind(cause_id)
        .fetch_optional(self.reads.pool)
        .await
        .map_err(db)?;
        let upstream = if self.own.data_asset_id.is_some() {
            "what this table is built from"
        } else {
            "what this pipeline reads"
        };
        Ok(cause.map(|(title, number, created_at, is_private, state)| {
            if is_private == Some(true) {
                return format!("- This alert is a consequence of a private alert, open on {upstream}. Only its owners may see it, so it is not named here.");
            }
            let number = number.filter(|number| !number.is_empty());
            let number = number.as_deref().unwrap_or("another alert");
            let title = clip(title.as_deref(), MAX_TITLE_LENGTH).unwrap_or_default();
            let state = state.map(|state| format!(" ({state})")).unwrap_or_default();
            format!(
                "- This alert is a consequence of {number} \"{title}\"{state}, opened {}, on {upstream}: investigate that one first.",
                self.when(Some(created_at))
            )
        }))
    }

    async fn table(&self, table: Uuid) -> Result<Option<String>, DbError> {
        let Reads { service, pool, .. } = self.reads;
        let told = table_in_words(service, pool, self.scope, table, self.now).await?;
        Ok(told.map(|told| format!("- The table: {told}")))
    }

    async fn lineage(&self) -> Result<Vec<String>, DbError> {
        let desk = LineageDesk {
            service: self.reads.service,
            pool: self.reads.pool,
            scope: self.scope,
        };
        investigated_alert::read_in_words(&desk, self.own.clone(), self.now).await
    }

    /// The services seen writing the table, the last seen first, with their failed writes and what
    /// was changed of them around the alert.
    async fn writers(&self, table: Uuid) -> Result<Vec<String>, DbError> {
        type WriterColumns = (Uuid, String, Option<i32>, Option<i32>, DateTime<Utc>);
        let found: Vec<WriterColumns> = sqlx::query_as(
            r#"SELECT "serviceId", "serviceName", "callCount", "errorCount", "lastSeenAt"
               FROM "DataAssetUsage"
               WHERE "projectId" = $1 AND "dataAssetId" = $2 AND "accessKind" = 'Write'
                 AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC, "_id" ASC
               LIMIT $3"#,
        )
        .bind(self.audience.project_id)
        .bind(table)
        .bind(MAX_WRITER_ROWS)
        .fetch_all(self.reads.pool)
        .await
        .map_err(db)?;
        let ids: Vec<String> = found.iter().map(|(id, ..)| id.to_string()).collect();
        let readable = read_readable_ids(self.reads.service, "Service", &ids, self.audience);
        let readable = readable.await?;
        let mut names: HashMap<Uuid, String> = HashMap::new();
        let mut lines = Vec::new();
        let of_everyone = found
            .into_iter()
            .filter(|(id, ..)| readable.contains(&id.to_string()));
        for (id, name, calls, failed, last_seen_at) in of_everyone.take(MAX_WRITERS) {
            lines.push(format!(
                "  - {name}: {} writes, {} of them failed; last seen {}.",
                calls.unwrap_or(0),
                failed.unwrap_or(0),
                self.when(Some(last_seen_at))
            ));
            names.insert(id, name);
        }
        if lines.is_empty() {
            return Ok(lines);
        }
        lines.insert(0, "- Services seen writing this table, from their database spans in the last hour they were read:".to_string());
        lines.extend(self.changes_of(&names).await);
        Ok(lines)
    }

    /// The deploys and the other changes of `services` around the alert, the newest first.
    async fn changes_of(&self, services: &HashMap<Uuid, String>) -> Vec<String> {
        let ids: Vec<Uuid> = services.keys().copied().collect();
        let statement = change_events_statement(
            self.audience.project_id,
            &ids,
            self.since,
            self.until,
            MAX_CHANGES,
        );
        let settings = QuerySettings::interactive();
        let clickhouse = self.reads.clickhouse;
        let read = clickhouse.query_statement_json_values(&statement, &settings);
        let changes = match read.await {
            Ok(changes) => changes,
            Err(error) => {
                tracing::error!(
                    alert_id = %self.own.alert_id,
                    "AI: could not read the changes of the services that write the table of a data alert: {error}"
                );
                return vec!["- The deploys and other changes of those services could not be read, so whether one changed from the day before the alert to the hour after is not known.".to_string()];
            }
        };
        if changes.is_empty() {
            return vec!["- No deploy or other change of those services was recorded from the day before the alert to the hour after.".to_string()];
        }
        let mut lines = vec!["- Deploys and other changes of those services from the day before the alert to the hour after, newest first:".to_string()];
        for change in &changes {
            let text = |column: &str| change[column].as_str().filter(|text| !text.is_empty());
            let service = text("primaryEntityId")
                .and_then(|id| Uuid::parse_str(id).ok())
                .and_then(|id| services.get(&id));
            lines.push(format!(
                "  - {} of {}: \"{}\", {}.",
                text("eventType").unwrap_or("change"),
                service.map_or("a writer", String::as_str),
                clip(text("title"), MAX_TITLE_LENGTH).unwrap_or_default(),
                self.when(change_time(change))
            ));
        }
        lines
    }

    /// A column that changed just before is often the whole story: a writer that still uses the
    /// old one fails.
    async fn changed_columns(&self, table: Uuid) -> Result<Vec<String>, DbError> {
        let changes: Vec<(String, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "postedAt" FROM "DataAssetFeed"
               WHERE "projectId" = $1 AND "dataAssetId" = $2 AND "dataAssetFeedEventType" = ANY($3)
                 AND "postedAt" >= $4 AND "postedAt" <= $5 AND "deletedAt" IS NULL
               ORDER BY "postedAt" DESC, "_id" ASC
               LIMIT $6"#,
        )
        .bind(self.audience.project_id)
        .bind(table)
        .bind(&COLUMN_EVENTS[..])
        .bind(self.since)
        .bind(self.until)
        .bind(MAX_CHANGES as i64)
        .fetch_all(self.reads.pool)
        .await
        .map_err(db)?;
        let line = |(said, at): &(String, Option<DateTime<Utc>>)| {
            let said = clip(Some(said), MAX_ERROR_LENGTH).unwrap_or_default();
            format!("- Its columns changed {}: {said}", self.when(*at))
        };
        Ok(changes.iter().map(line).collect())
    }

    /// The runs of the pipelines that write the alert's table, or of the pipeline it is about.
    async fn runs(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for pipeline in self.or_nothing(self.pipelines().await, "the pipelines that write it") {
            let runs = self.runs_of(pipeline).await;
            lines.extend(self.or_nothing(runs, "the runs of a pipeline"));
        }
        lines
    }

    async fn pipelines(&self) -> Result<Vec<Uuid>, DbError> {
        type WriteColumns = (Option<Uuid>, Uuid, Option<Uuid>, DateTime<Utc>);
        let mut pipelines: Vec<Uuid> = Vec::new();
        if let Some(table) = self.own.data_asset_id {
            let rows: Vec<WriteColumns> = sqlx::query_as(
                r#"SELECT "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "lastSeenAt"
                   FROM "DataAssetLineage"
                   WHERE "projectId" = $1 AND "downstreamDataAssetId" = $2
                     AND "dataPipelineId" IS NOT NULL AND "deletedAt" IS NULL
                   ORDER BY "lastSeenAt" DESC, "_id" ASC
                   LIMIT $3"#,
            )
            .bind(self.audience.project_id)
            .bind(table)
            .bind(MAX_WRITE_ROWS)
            .fetch_all(self.reads.pool)
            .await
            .map_err(db)?;
            let rows = rows
                .into_iter()
                .map(|(upstream, downstream, pipeline, last_seen_at)| EdgeRow {
                    upstream_data_asset_id: upstream,
                    downstream_data_asset_id: downstream,
                    data_pipeline_id: pipeline,
                    source: None,
                    last_seen_at: Some(last_seen_at),
                })
                .collect();
            let readable = ScopeReadable {
                service: self.reads.service,
                scope: self.scope,
            };
            let rows = keep_readable_writes(rows, Some(&readable)).await?;
            pipelines.extend(rows.iter().filter_map(|row| row.data_pipeline_id));
        }
        pipelines.extend(self.own.data_pipeline_id);
        let mut told: Vec<Uuid> = Vec::new();
        for pipeline in pipelines {
            if told.len() < MAX_PIPELINES && !told.contains(&pipeline) {
                told.push(pipeline);
            }
        }
        Ok(told)
    }

    /// The last runs of a pipeline since the day before the alert, or that none came.
    async fn runs_of(&self, pipeline_id: Uuid) -> Result<Vec<String>, DbError> {
        type PipelineColumns = (
            String,
            String,
            Option<i32>,
            Option<i32>,
            Option<DateTime<Utc>>,
        );
        type RunColumns = (String, Option<DateTime<Utc>>, Option<i32>, Option<String>);
        let pipeline: Option<PipelineColumns> = sqlx::query_as(
            r#"SELECT "jobNamespace", "jobName", "expectedRunIntervalInSeconds",
                      "typicalRunDurationInSeconds", "lastRunStartedAt"
               FROM "DataPipeline"
               WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.audience.project_id)
        .bind(pipeline_id)
        .fetch_optional(self.reads.pool)
        .await
        .map_err(db)?;
        let Some((namespace, name, interval, duration, last_started_at)) = pipeline else {
            return Ok(Vec::new());
        };
        let runs: Vec<RunColumns> = sqlx::query_as(
            r#"SELECT "state", "startedAt", "durationInSeconds", "errorMessage"
               FROM "DataPipelineRun"
               WHERE "projectId" = $1 AND "dataPipelineId" = $2 AND "startedAt" >= $3
                 AND "deletedAt" IS NULL
               ORDER BY "startedAt" DESC, "_id" ASC
               LIMIT $4"#,
        )
        .bind(self.audience.project_id)
        .bind(pipeline_id)
        .bind(self.since)
        .bind(MAX_RUNS_PER_PIPELINE)
        .fetch_all(self.reads.pool)
        .await
        .map_err(db)?;

        let name = if namespace.is_empty() {
            name
        } else {
            format!("{namespace}/{name}")
        };
        let pipeline = if self.own.data_pipeline_id == Some(pipeline_id) {
            format!("This alert is about the pipeline {name}")
        } else {
            format!("The pipeline {name} writes this table")
        };
        let every = |seconds: Option<i32>, what: &str| {
            let seconds = seconds.filter(|seconds| *seconds > 0)?;
            Some(format!("{what} {}", describe_duration(f64::from(seconds))))
        };
        let usual: Vec<String> = [
            every(interval, "it usually runs every"),
            every(duration, "a run usually takes"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let usual = usual.join(", and ");
        if runs.is_empty() {
            let last = last_started_at
                .map(|at| format!(" (its last run started {})", self.when(Some(at))));
            let last = last.unwrap_or_default();
            let though = if usual.is_empty() {
                usual
            } else {
                format!(", though {usual}")
            };
            return Ok(vec![format!("- {pipeline}; it has not run since the day before the alert{last}{though}. A missing run is a likely cause.")]);
        }
        let usual = if usual.is_empty() {
            usual
        } else {
            format!(" ({usual})")
        };
        let mut lines = vec![format!(
            "- {pipeline}{usual}. Its runs since the day before the alert, newest first:"
        )];
        for (state, started_at, duration, error) in &runs {
            let took = every(*duration, ", took").unwrap_or_default();
            let error = clip(error.as_deref(), MAX_ERROR_LENGTH)
                .map(|error| format!(", error: {error}"))
                .unwrap_or_default();
            lines.push(format!(
                "  - {state}, started {}{took}{error}",
                self.when(*started_at)
            ));
        }
        Ok(lines)
    }

    /// "5 hours ago (2026-11-10T07:00:00.000Z)".
    fn when(&self, at: Option<DateTime<Utc>>) -> String {
        let Some(at) = at else {
            return "an unknown time".to_string();
        };
        let seconds = (self.now - at).num_milliseconds() as f64 / 1000.0;
        if seconds < 0.0 {
            return iso(at);
        }
        format!("{} ago ({})", describe_duration(seconds), iso(at))
    }
}

/// When a change was made, as ClickHouse answers it.
fn change_time(change: &Value) -> Option<DateTime<Utc>> {
    parse_datetime_value(&change["time"]).ok()
}
