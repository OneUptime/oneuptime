//! Why an investigation could not tell the cause, when no logs were there to read (Node's
//! `InvestigationLogStall`): its activity says so, and its card offers to set logs up. Decided
//! from what the server knows - what the run's searches found, and whether any log arrived -
//! never from what the model wrote.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::quote_clickhouse_string;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::{iso, RunSubject};
use crate::ai_memory::MemorySubjectKind;
use crate::investigation_report::ReportCitation;
use crate::toolbox::ClickHouseQueryClient;

/// The tools whose citations are searches of the logs.
const LOG_TOOLS: [&str; 2] = ["search_logs", "log_histogram"];
/// How far before the record started its logs are looked for.
const WINDOW_MINUTES_BEFORE: i64 = 60;

/// What the activity of an investigation that could not tell the cause says of its logs; none
/// when one of its searches found a line, or when logs arrive and it searched for none. A read
/// that fails is logged, and leaves only its own searches to speak.
pub(crate) async fn check(
    pool: &PgPool,
    clickhouse: Option<&Arc<dyn ClickHouseQueryClient>>,
    about: RunSubject,
    citations: &[ReportCitation],
) -> Option<Value> {
    let searches: Vec<&ReportCitation> = citations
        .iter()
        .filter(|citation| LOG_TOOLS.contains(&citation.tool_name.trim()))
        .collect();
    if searches.iter().any(|search| search.row_count > 0) {
        return None;
    }
    let now = Utc::now();
    let started_at = match started_at(pool, about).await {
        Ok(started_at) => started_at.unwrap_or(now).min(now),
        Err(error) => {
            tracing::error!(run_id = %about.run_id, "AI: could not read when the record of an inconclusive investigation started: {error}");
            return None;
        }
    };
    let start = started_at - Duration::minutes(WINDOW_MINUTES_BEFORE);
    let has_logs = has_logs(clickhouse, about.project_id, start, now).await;
    let kind = about.kind.as_str();
    let (reason, message) = match (has_logs, searches.len()) {
        (Some(false), _) => (
            "NoLogs",
            format!("No logs reached OneUptime from the hour before this {kind} started, so OneUptime AI had none to read."),
        ),
        (_, 0) => return None,
        (_, searched) => {
            let times = match searched {
                1 => "once".to_string(),
                searched => format!("{searched} times"),
            };
            let message =
                format!("OneUptime AI searched the logs {times} and found nothing about this {kind}.");
            ("NoMatchingLogs", message)
        }
    };
    Some(json!({
        "message": message,
        "logStall": {
            "reason": reason,
            "logSearchCount": searches.len(),
            "windowStart": iso(start),
            "windowEnd": iso(now),
        },
    }))
}

/// When the record started.
async fn started_at(
    pool: &PgPool,
    about: RunSubject,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let sql = match about.kind {
        MemorySubjectKind::Incident => r#"SELECT "createdAt" FROM "Incident" WHERE "_id" = $1"#,
        MemorySubjectKind::Alert => r#"SELECT "createdAt" FROM "Alert" WHERE "_id" = $1"#,
    };
    sqlx::query_scalar(sql)
        .bind(about.id)
        .fetch_optional(pool)
        .await
}

/// Whether any log of the project's is from the window, or none when that cannot be read.
async fn has_logs(
    clickhouse: Option<&Arc<dyn ClickHouseQueryClient>>,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Option<bool> {
    let at = |at: DateTime<Utc>| {
        let at = quote_clickhouse_string(&iso(at));
        format!("parseDateTime64BestEffort({at})")
    };
    let sql = format!(
        "SELECT 1 AS found FROM LogItemV3 WHERE projectId = '{project_id}' AND time >= {} \
         AND time < {} AND retentionDate >= now() LIMIT 1",
        at(start),
        at(end)
    );
    match clickhouse?.query_json_rows(&sql).await {
        Ok(rows) => Some(!rows.is_empty()),
        Err(error) => {
            tracing::warn!(%project_id, "AI: could not tell whether logs reached a project for an inconclusive investigation: {error}");
            None
        }
    }
}
