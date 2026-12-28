//! Is a table fresh? Answered in words and facts, for the person or agent who asked (Node's
//! `DataTableAnswer.ts`, at `9d77202ce4e`): what the MCP server's tool and the CLI read.
//!
//! It names the table's open alerts, the pipelines that write it, the data products it is part of
//! and the dashboards built on it, each as the reader may see them: a private alert is its
//! owners', and a pipeline, or a table it moves data from, that the reader may not read is never
//! told of.

use crate::data_observability::asset_facts::data_asset_freshness;
use crate::data_observability::attention::{columns, open_alerts};
use crate::data_observability::js::js_trim;
use crate::data_observability::read_scope::{any_of, db, iso, query, row, ReadScope};
use crate::data_observability::stores::text_or_none;
use crate::data_observability::table_reads::table_dashboards;
use chrono::{DateTime, Utc};
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::{DbError, PgService};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// The most tables a reference answers with.
const MAX_TABLES_ANSWERED: i64 = 5;
/// The most of each list told.
const MAX_LISTED: usize = 5;
/// The most of a table's alerts and writes read.
const MAX_READ: i64 = 20;

/// "every 15 minutes", "every 2 hours", "every day" (`describeInterval`).
fn describe_interval(seconds: i64) -> String {
    let every = |count: i64, unit: &str| {
        if count == 1 {
            format!("every {unit}")
        } else {
            format!("every {count} {unit}s")
        }
    };
    let minutes = rounded(seconds, 60).max(1);
    if minutes < 60 {
        return every(minutes, "minute");
    }
    let hours = rounded(minutes, 60);
    if hours < 24 {
        return every(hours, "hour");
    }
    every(rounded(hours, 24), "day")
}

/// "12 minutes", "6 hours", "3 days" (`describeDuration`).
fn describe_duration(seconds: i64) -> String {
    let said = |count: i64, unit: &str| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count} {unit}{plural}")
    };
    let minutes = rounded(seconds, 60).max(1);
    if minutes < 60 {
        return said(minutes, "minute");
    }
    let hours = rounded(minutes, 60);
    if hours < 48 {
        return said(hours, "hour");
    }
    format!("{} days", rounded(hours, 24))
}

fn rounded(value: i64, per: i64) -> i64 {
    ((value as f64) / (per as f64)).round() as i64
}

/// An open alert on a table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenAlert {
    id: Uuid,
    title: String,
    number: Option<String>,
    state: Option<String>,
}

/// A pipeline that writes a table, as its last run went.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Writer {
    name: String,
    last_run_state: Option<String>,
    last_run_started_at: Option<DateTime<Utc>>,
    last_error_message: Option<String>,
}

/// What is known of a table (`DataTableAnswer`).
#[derive(Debug, Clone, PartialEq)]
struct Answer {
    id: Uuid,
    table: String,
    database: String,
    freshness: &'static str,
    last_changed_at: Option<DateTime<Utc>>,
    usual_interval_in_seconds: Option<i64>,
    late_by_seconds: i64,
    row_count: Option<i64>,
    is_dropped: bool,
    open_alerts: Vec<OpenAlert>,
    writers: Vec<Writer>,
    /// Each data product's name and status.
    products: Vec<(String, Option<String>)>,
    /// Each dashboard's name and tool, and the table built from this one it reads, when it does
    /// not read this one.
    dashboards: Vec<(String, String, Option<String>)>,
}

impl Answer {
    /// The answer in a few sentences (`formatDataTableAnswer`).
    fn in_words(&self, now: DateTime<Utc>) -> String {
        let since = |at: DateTime<Utc>| describe_duration((now - at).num_seconds());
        let name = if self.database.is_empty() {
            self.table.clone()
        } else {
            format!("{} ({})", self.table, self.database)
        };
        let ago = self.last_changed_at.map(since);
        let usually = self
            .usual_interval_in_seconds
            .map(|interval| format!("; it usually changes {}", describe_interval(interval)))
            .unwrap_or_default();
        let last_changed = ago.as_deref().unwrap_or_default();
        let mut lines = vec![if self.is_dropped {
            format!("{name} is gone from its database: it was dropped.")
        } else {
            match self.freshness {
                "Fresh" => format!("{name} is fresh: it last changed {last_changed} ago{usually}."),
                "Late" => format!(
                    "{name} is late by {}: it last changed {last_changed} ago{usually}.",
                    describe_duration(self.late_by_seconds)
                ),
                "Not Applicable" => format!("{name} is a view: it holds no rows of its own, so it is as fresh as the tables it reads."),
                "Not Watched" => format!("{name} is not read: its database is not watched, or was not read since it is watched again, so whether the table is fresh is not known."),
                _ if ago.is_some() => format!("{name} last changed {last_changed} ago; how often it usually changes is not known yet, so it is not called fresh or late."),
                _ => format!("{name} has not been seen changing yet, so whether it is fresh is not known."),
            }
        }];
        let in_brackets = |text: Option<&str>| text.map(|t| format!(" ({t})")).unwrap_or_default();
        if self.open_alerts.is_empty() {
            lines.push("No open alert on it.".to_string());
        } else {
            let told: Vec<String> = self
                .open_alerts
                .iter()
                .map(|alert| {
                    let number = alert
                        .number
                        .as_ref()
                        .map(|n| format!("{n} "))
                        .unwrap_or_default();
                    format!(
                        "{number}{}{}",
                        alert.title,
                        in_brackets(alert.state.as_deref())
                    )
                })
                .collect();
            lines.push(format!("Open alerts: {}.", told.join("; ")));
        }
        for writer in &self.writers {
            let Some(state) = &writer.last_run_state else {
                continue;
            };
            let when = writer
                .last_run_started_at
                .map(|at| format!(" {} ago", since(at)))
                .unwrap_or_default();
            lines.push(if matches!(state.as_str(), "FAIL" | "ABORT") {
                let why = writer
                    .last_error_message
                    .as_ref()
                    .map_or_else(|| ".".to_string(), |error| format!(": {error}"));
                format!(
                    "Its writer, the pipeline {}, failed its last run{when}{why}",
                    writer.name
                )
            } else {
                format!(
                    "Its writer, the pipeline {}, last ran{when} ({}).",
                    writer.name,
                    state.to_lowercase()
                )
            });
        }
        if !self.products.is_empty() {
            let told: Vec<String> = self
                .products
                .iter()
                .map(|(name, status)| format!("{name}{}", in_brackets(status.as_deref())))
                .collect();
            lines.push(format!("Part of: {}.", told.join(", ")));
        }
        if !self.dashboards.is_empty() {
            let told: Vec<String> = self
                .dashboards
                .iter()
                .take(MAX_LISTED)
                .map(|(name, tool, via)| match via {
                    Some(table) => format!("{name} ({tool}, through {table})"),
                    None => format!("{name} ({tool})"),
                })
                .collect();
            lines.push(format!("Dashboards built on it: {}.", told.join(", ")));
        }
        lines.join(" ")
    }

    fn to_json(&self, now: DateTime<Utc>) -> Value {
        json!({
            "dataAssetId": self.id.to_string(),
            "table": self.table,
            "database": self.database,
            "freshness": self.freshness,
            "lastChangedAt": self.last_changed_at.map(iso),
            "usualIntervalInSeconds": self.usual_interval_in_seconds,
            "lateBySeconds": self.late_by_seconds,
            "rowCount": self.row_count,
            "isDropped": self.is_dropped,
            "openAlerts": self
                .open_alerts
                .iter()
                .map(|alert| json!({
                    "alertId": alert.id.to_string(), "title": alert.title,
                    "number": alert.number, "state": alert.state
                }))
                .collect::<Vec<_>>(),
            "writerPipelines": self
                .writers
                .iter()
                .map(|writer| json!({
                    "name": writer.name, "lastRunState": writer.last_run_state,
                    "lastRunStartedAt": writer.last_run_started_at.map(iso),
                    "lastErrorMessage": writer.last_error_message
                }))
                .collect::<Vec<_>>(),
            "dataProducts": self
                .products
                .iter()
                .map(|(name, status)| json!({ "name": name, "status": status }))
                .collect::<Vec<_>>(),
            "dashboards": self
                .dashboards
                .iter()
                .map(|(name, tool, via)| json!({ "name": name, "tool": tool, "via": via }))
                .collect::<Vec<_>>(),
            "answer": self.in_words(now),
        })
    }
}

/// The tables a reference means (`findTables`): an id, a `schema.table` key, or a table's name
/// alone; one still in its database first.
pub(crate) async fn find_tables(
    pool: &PgPool,
    project_id: Uuid,
    reference: &str,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let text = js_trim(reference);
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let conditions: &[&str] = if is_js_uuid(text) {
        &[r#""_id"::text = lower($2)"#]
    } else {
        &[
            r#"lower("assetKey") = lower($2)"#,
            r#"lower("name") = lower($2)"#,
        ]
    };
    for condition in conditions {
        let sql = format!(
            r#"SELECT "_id" FROM "DataAsset"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND {condition}
               ORDER BY "isDropped" ASC, "_id" ASC LIMIT $3"#
        );
        let found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(text)
            .bind(MAX_TABLES_ANSWERED)
            .fetch_all(pool)
            .await?;
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Ok(Vec::new())
}

/// What is known of each table a reference means, of those the reader may read (the
/// `tables/freshness` route).
pub async fn answer_about_tables(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    reference: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Value>, DbError> {
    let mut tables = find_tables(pool, scope.project_id, reference)
        .await
        .map_err(db)?;
    if !scope.is_whole_project() {
        let readable = scope.readable_tables(service, &tables).await?;
        tables.retain(|table| readable.contains(table));
    }
    let mut answers = Vec::new();
    for table in tables {
        if let Some(answer) = answer_about(service, pool, scope, table, now).await? {
            answers.push(answer.to_json(now));
        }
    }
    Ok(answers)
}

/// What is known of the table `id`, in a few sentences, as `scope` reads what is next to it; none
/// when it is gone. The table itself is told whoever may read it: the caller names it.
pub(crate) async fn table_in_words(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<String>, DbError> {
    let answer = answer_about(service, pool, scope, id, now).await?;
    Ok(answer.map(|answer| answer.in_words(now)))
}

async fn answer_about(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<Answer>, DbError> {
    let asset = sqlx::query(
        r#"SELECT "assetKey", "dataStoreName", "assetKind", "lastCollectedAt", "lastChangedAt",
                  "updateIntervalInSeconds", "rowCount", "isDropped"
           FROM "DataAsset" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(scope.project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(asset) = asset else {
        return Ok(None);
    };
    let text = |column: &str| asset.try_get::<Option<String>, _>(column).map_err(db);
    let last_changed_at: Option<DateTime<Utc>> = asset.try_get("lastChangedAt").map_err(db)?;
    let interval = asset
        .try_get::<Option<i32>, _>("updateIntervalInSeconds")
        .map_err(db)?
        .map(i64::from)
        .filter(|interval| *interval > 0);
    let kind = text("assetKind")?;
    let (freshness, late_by_seconds) = data_asset_freshness(
        kind.as_deref().unwrap_or_default(),
        asset.try_get("lastCollectedAt").map_err(db)?,
        last_changed_at,
        interval,
        now,
    );
    let products: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT p."name", p."status" FROM "DataProduct" p
           INNER JOIN "DataProductDataAsset" a ON a."dataProductId" = p."_id"
           WHERE p."projectId" = $1 AND a."dataAssetId" = $2 AND p."deletedAt" IS NULL
           ORDER BY p."name" ASC LIMIT $3"#,
    )
    .bind(scope.project_id)
    .bind(id)
    .bind(MAX_LISTED as i64)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let dashboards = table_dashboards(service, pool, scope, id)
        .await?
        .iter()
        .map(|dashboard| {
            let text = |name: &str| dashboard[name].as_str().unwrap_or_default().to_string();
            let via = dashboard["via"]["table"].as_str().map(str::to_string);
            (text("name"), text("tool"), via)
        })
        .collect();
    Ok(Some(Answer {
        id,
        table: text("assetKey")?.unwrap_or_default(),
        database: text("dataStoreName")?.unwrap_or_default(),
        freshness: freshness.as_str(),
        last_changed_at,
        usual_interval_in_seconds: interval,
        late_by_seconds,
        row_count: asset.try_get("rowCount").map_err(db)?,
        is_dropped: asset.try_get("isDropped").map_err(db)?,
        open_alerts: alerts_on(service, pool, scope, id).await?,
        writers: writers_of(service, pool, scope, id).await?,
        products: products
            .into_iter()
            .map(|(name, status)| (name, status.filter(|status| !status.is_empty())))
            .collect(),
        dashboards,
    }))
}

/// The open alerts about a table that the reader may see, the newest first.
async fn alerts_on(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    id: Uuid,
) -> Result<Vec<OpenAlert>, DbError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "alertId" FROM "DataAlert"
           WHERE "projectId" = $1 AND "dataAssetId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $3"#,
    )
    .bind(scope.project_id)
    .bind(id)
    .bind(MAX_READ)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut select = columns(&["_id", "title", "alertNumberWithPrefix"]);
    select.insert("currentAlertState".to_string(), json!({ "name": true }));
    let mut alerts = open_alerts(
        service,
        scope.project_id,
        query([("_id", any_of(ids.iter().copied()))]),
        &select,
        u32::try_from(ids.len()).unwrap_or(u32::MAX),
        scope.reader(),
    )
    .await?;
    // Read oldest first; told newest first.
    alerts.reverse();
    Ok(alerts
        .iter()
        .filter_map(|alert| {
            Some(OpenAlert {
                id: row::id(alert, "_id")?,
                title: row::text(alert, "title").unwrap_or_default().to_string(),
                number: row::text(alert, "alertNumberWithPrefix").map(str::to_string),
                state: alert
                    .get("currentAlertState")
                    .and_then(Value::as_object)
                    .and_then(|state| row::text(state, "name"))
                    .map(str::to_string),
            })
        })
        .take(MAX_LISTED)
        .collect())
}

/// The pipelines that write a table, as last seen writing it (`keepReadableWrites`): none its
/// reader may not read, nor one moving data from a table they may not read.
async fn writers_of(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    id: Uuid,
) -> Result<Vec<Writer>, DbError> {
    let edges = sqlx::query(
        r#"SELECT l."upstreamDataAssetId", l."dataPipelineId", p."jobName", p."lastRunState",
                  p."lastRunStartedAt", p."lastErrorMessage"
           FROM "DataAssetLineage" l
           INNER JOIN "DataPipeline" p ON p."_id" = l."dataPipelineId" AND p."deletedAt" IS NULL
           WHERE l."projectId" = $1 AND l."downstreamDataAssetId" = $2 AND l."deletedAt" IS NULL
           ORDER BY l."lastSeenAt" DESC, l."_id" ASC LIMIT $3"#,
    )
    .bind(scope.project_id)
    .bind(id)
    .bind(MAX_READ)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut pipelines: Vec<Uuid> = Vec::new();
    let mut sources: Vec<Uuid> = Vec::new();
    for edge in &edges {
        pipelines.push(edge.try_get("dataPipelineId").map_err(db)?);
        sources.extend(
            edge.try_get::<Option<Uuid>, _>("upstreamDataAssetId")
                .map_err(db)?,
        );
    }
    let readable = if scope.is_whole_project() {
        None
    } else {
        Some((
            scope.readable_pipelines(service, &pipelines).await?,
            scope.readable_tables(service, &sources).await?,
        ))
    };
    let mut seen = HashSet::new();
    let mut writers = Vec::new();
    for edge in &edges {
        let pipeline: Uuid = edge.try_get("dataPipelineId").map_err(db)?;
        let source: Option<Uuid> = edge.try_get("upstreamDataAssetId").map_err(db)?;
        let is_told = readable.as_ref().is_none_or(|(pipelines, tables)| {
            pipelines.contains(&pipeline) && source.is_none_or(|source| tables.contains(&source))
        });
        if !is_told || !seen.insert(pipeline) {
            continue;
        }
        let text = |column: &str| {
            edge.try_get::<Option<String>, _>(column)
                .map(|text| text_or_none(text.as_deref()).map(str::to_string))
                .map_err(db)
        };
        writers.push(Writer {
            name: text("jobName")?.unwrap_or_default(),
            last_run_state: text("lastRunState")?,
            last_run_started_at: edge.try_get("lastRunStartedAt").map_err(db)?,
            last_error_message: text("lastErrorMessage")?,
        });
        if writers.len() >= MAX_LISTED {
            break;
        }
    }
    Ok(writers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn answer(now: DateTime<Utc>) -> Answer {
        Answer {
            id: Uuid::nil(),
            table: "public.orders".to_string(),
            database: "Shop".to_string(),
            freshness: "Late",
            last_changed_at: Some(now - Duration::hours(5)),
            usual_interval_in_seconds: Some(3_600),
            late_by_seconds: 3 * 3_600,
            row_count: Some(10),
            is_dropped: false,
            open_alerts: vec![OpenAlert {
                id: Uuid::nil(),
                title: "Orders are late".to_string(),
                number: Some("ALT-7".to_string()),
                state: Some("Identified".to_string()),
            }],
            writers: vec![Writer {
                name: "load_orders".to_string(),
                last_run_state: Some("FAIL".to_string()),
                last_run_started_at: Some(now - Duration::minutes(90)),
                last_error_message: Some("relation does not exist".to_string()),
            }],
            products: vec![("Revenue".to_string(), Some("Late".to_string()))],
            dashboards: vec![
                ("Orders today".to_string(), "Metabase".to_string(), None),
                (
                    "Revenue".to_string(),
                    "Metabase".to_string(),
                    Some("public.revenue".to_string()),
                ),
            ],
        }
    }

    #[test]
    fn a_table_is_told_of_in_sentences() {
        let now = Utc::now();
        assert_eq!(
            answer(now).in_words(now),
            "public.orders (Shop) is late by 3 hours: it last changed 5 hours ago; it usually changes every hour. Open alerts: ALT-7 Orders are late (Identified). Its writer, the pipeline load_orders, failed its last run 2 hours ago: relation does not exist Part of: Revenue (Late). Dashboards built on it: Orders today (Metabase), Revenue (Metabase, through public.revenue)."
        );
        let quiet = Answer {
            freshness: "Unknown",
            last_changed_at: None,
            open_alerts: Vec::new(),
            writers: Vec::new(),
            products: Vec::new(),
            dashboards: Vec::new(),
            ..answer(now)
        };
        assert_eq!(
            quiet.in_words(now),
            "public.orders (Shop) has not been seen changing yet, so whether it is fresh is not known. No open alert on it."
        );
        let dropped = Answer {
            is_dropped: true,
            ..quiet
        };
        assert!(dropped
            .in_words(now)
            .starts_with("public.orders (Shop) is gone from its database: it was dropped."));
    }

    #[test]
    fn intervals_and_durations_are_said_as_people_say_them() {
        assert_eq!(describe_interval(30), "every minute");
        assert_eq!(describe_interval(900), "every 15 minutes");
        assert_eq!(describe_interval(86_400), "every day");
        assert_eq!(describe_interval(3 * 86_400), "every 3 days");
        assert_eq!(describe_duration(86_400), "24 hours");
        assert_eq!(describe_duration(3 * 86_400), "3 days");
    }
}
