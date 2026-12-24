//! Security events sent on to the SIEMs a project uses (`SecurityEvents:ForwardSecurityEvents`),
//! as Node's `SecurityEvent/Destinations/SecurityEventForwarder.ts` sends them: every minute, for
//! each destination, the events that ARRIVED since the last run, in the order they arrived - the
//! detections, or all of them when the destination asks - each once, as that SIEM takes them
//! ([`siems`]).
//!
//! Events are read a window at a time (five minutes), half a minute behind the clock so a
//! window's last events have landed, a thousand at a time. A SIEM that stops taking them stops
//! the run where it stopped, and says why on the destination; the next goes on from the first
//! event it did not take. A destination that fell more than a day behind starts again from there.
//! What OneUptime read from a SIEM is never sent back to it, and the setup test's events to none.

pub mod catalog;
pub mod destination_test;
pub mod send;
pub mod siems;

use crate::security_arrivals::{
    iso, push_after_arrival_place, push_arrival_order, read_iso, read_page_end, ArrivalPlace,
};
use crate::security_data_arrivals::{Pipeline, SECURITY_EVENTS};
use crate::security_project_turns::Turn;
use chrono::{DateTime, Duration, Utc};
use ou_crypto::decrypt_with_rotation;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, parse_datetime_str, ChParamType,
    ClickHouseClient, ParamOptions, QuerySettings, Statement,
};
use ou_security::siem_events::{
    read_security_event_record, SecurityEventRecord, SECURITY_EVENT_RECORD_COLUMNS,
};
use ou_workers::ExecutorDeps;
use send::{DestinationTransport, SendResult};
use serde_json::{json, Map, Value};
use siems::{DestinationSettings, Siem, UNKNOWN_PROVIDER_MESSAGE};
use sqlx::Row;
use tokio::time::Instant;
use uuid::Uuid;

/// Events younger than this wait for the next run.
const FORWARD_SETTLE_IN_SECONDS: i64 = 30;
/// The longest window one read covers.
const FORWARD_WINDOW_IN_SECONDS: i64 = 5 * 60;
/// The most windows of one run.
const FORWARD_MAX_WINDOWS_PER_RUN: u64 = 12;
/// The most events of one run.
const FORWARD_MAX_EVENTS_PER_RUN: usize = 50_000;
/// The events one read takes.
const FORWARD_PAGE_SIZE: usize = 1000;
/// A destination further behind than this starts again from here.
const FORWARD_MAX_BACKLOG_IN_HOURS: i64 = 24;
/// Events that happened this long before they arrived are not sent.
const FORWARD_LATE_EVENT_WINDOW_IN_HOURS: i64 = 24;
/// The product the setup test's events name (`SETUP_TEST_PRODUCT_NAME`).
pub const SETUP_TEST_PRODUCT_NAME: &str = "OneUptime setup test";
/// OCSF Findings, what "Detections only" sends.
const FINDINGS_CATEGORY_UID: &str = "2";
const ORDER_COLUMNS: [&str; 1] = ["_id"];

/// What one sweep did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ForwardSummary {
    /// Destinations that had a turn.
    pub destinations: u64,
    /// Those that stopped before the end, with why on the destination.
    pub failed: u64,
    /// Events SIEMs took.
    pub sent: u64,
    /// Events SIEMs refused for good.
    pub rejected: u64,
}

/// An enabled destination, as a run reads it.
#[derive(Debug)]
struct Destination {
    id: Uuid,
    project_id: Uuid,
    settings: DestinationSettings,
    findings_only: bool,
    cursor: Option<String>,
    last_send_result: Map<String, Value>,
}

/// The events of a window, after `after`, in the order they arrived (`findArrivedEvents`).
struct Arrivals<'a> {
    clickhouse: &'a ClickHouseClient,
    project_id: Uuid,
    findings_only: bool,
    excluded_products: Vec<String>,
}

impl Arrivals<'_> {
    fn push_condition(
        &self,
        stmt: &mut Statement,
        arrived_after: DateTime<Utc>,
        arrived_until: DateTime<Utc>,
    ) {
        stmt.push_sql(" FROM ");
        stmt.push_identifier(self.clickhouse.database());
        stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.project_id.to_string());
        stmt.push_sql(" AND time >= ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(
                arrived_after - Duration::hours(FORWARD_LATE_EVENT_WINDOW_IN_HOURS),
            ),
        );
        stmt.push_sql(" AND createdAt > ");
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(arrived_after),
        );
        stmt.push_sql(" AND createdAt <= ");
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(arrived_until),
        );
        if self.findings_only {
            stmt.push_sql(" AND categoryUid = ");
            stmt.push_param(ChParamType::Int64, FINDINGS_CATEGORY_UID);
        }
        stmt.push_sql(" AND NOT has(");
        stmt.push_text_array_param(&self.excluded_products, ParamOptions::plain());
        stmt.push_sql(", productName)");
    }

    async fn rows(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_json_values(statement, &QuerySettings::background())
            .await
            .map_err(|e| format!("The security events to send could not be read: {e}"))
    }

    async fn page(
        &self,
        arrived_after: DateTime<Utc>,
        arrived_until: DateTime<Utc>,
        after: Option<&ArrivalPlace>,
    ) -> Result<Vec<Value>, String> {
        let mut stmt = Statement::from_sql(format!(
            "SELECT {}",
            SECURITY_EVENT_RECORD_COLUMNS.join(", ")
        ));
        self.push_condition(&mut stmt, arrived_after, arrived_until);
        if let Some(after) = after {
            push_after_arrival_place(&mut stmt, &ORDER_COLUMNS, after);
        }
        push_arrival_order(&mut stmt, &ORDER_COLUMNS);
        stmt.push_sql(" LIMIT ");
        stmt.push_param(ChParamType::Int64, FORWARD_PAGE_SIZE.to_string());
        self.rows(&stmt).await
    }

    /// The place of the `count`th event of a window, for a run before that kept only how many it
    /// had sent of it.
    async fn place_of(
        &self,
        arrived_after: DateTime<Utc>,
        arrived_until: DateTime<Utc>,
        count: u64,
    ) -> Result<Option<ArrivalPlace>, String> {
        let mut stmt = Statement::from_sql("SELECT createdAt, _id");
        self.push_condition(&mut stmt, arrived_after, arrived_until);
        push_arrival_order(&mut stmt, &ORDER_COLUMNS);
        stmt.push_sql(" LIMIT 1 OFFSET ");
        stmt.push_param(ChParamType::Int64, count.saturating_sub(1).to_string());
        read_page_end(&self.rows(&stmt).await?, &ORDER_COLUMNS, "security event")
    }
}

/// Where a run stopped in a window (`keepPlace`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct StoppedAt {
    window_start: Option<DateTime<Utc>>,
    processed: u64,
    after: Option<ArrivalPlace>,
}

impl StoppedAt {
    /// Where the run before stopped, when its window starts at `cursor` (`readStoppedAt`).
    fn read(previous: &Map<String, Value>, cursor: DateTime<Utc>) -> Self {
        if previous.get("partialWindowStart").and_then(Value::as_str) != Some(iso(cursor).as_str())
        {
            return Self::default();
        }
        let id = previous
            .get("partialWindowLastId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        Self {
            window_start: Some(cursor),
            processed: previous
                .get("partialWindowProcessed")
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite() && *n > 0.0)
                .map_or(0, |n| n.trunc() as u64),
            after: read_iso(previous.get("partialWindowLastArrivedAt"))
                .zip(id)
                .map(|(created_at, id)| ArrivalPlace {
                    created_at,
                    keys: vec![id.to_string()],
                }),
        }
    }

    fn write(&self, result: &mut Map<String, Value>) {
        let after = self.after.as_ref();
        for (key, value) in [
            (
                "partialWindowStart",
                json!(self.window_start.map(iso).unwrap_or_default()),
            ),
            ("partialWindowProcessed", json!(self.processed)),
            (
                "partialWindowLastArrivedAt",
                json!(after.map(|a| iso(a.created_at)).unwrap_or_default()),
            ),
            (
                "partialWindowLastId",
                json!(after
                    .and_then(|a| a.keys.first().cloned())
                    .unwrap_or_default()),
            ),
        ] {
            result.insert(key.to_string(), value);
        }
    }
}

/// One destination's run (`forwardDestination`): the events that arrived since its cursor sent,
/// its cursor and result written. Also returns whether it stopped since its time was over.
async fn forward_destination(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    transport: &dyn DestinationTransport,
    destination: &Destination,
    deadline: Instant,
    now: DateTime<Utc>,
) -> Result<(SendResult, bool), String> {
    let settings = &destination.settings;
    siems::validate_settings(settings)?;
    let until = now - Duration::seconds(FORWARD_SETTLE_IN_SECONDS);
    let oldest_allowed = now - Duration::hours(FORWARD_MAX_BACKLOG_IN_HOURS);
    let mut cursor = destination
        .cursor
        .as_deref()
        .and_then(|cursor| DateTime::parse_from_rfc3339(cursor).ok())
        .map_or(until, |cursor| cursor.with_timezone(&Utc));
    let mut resume = StoppedAt::read(&destination.last_send_result, cursor);
    let skipped_backlog = cursor < oldest_allowed;
    if skipped_backlog {
        cursor = oldest_allowed;
        resume = StoppedAt::default();
        tracing::warn!(destination_id = %destination.id, "SecurityEventForwarder: the destination fell more than {FORWARD_MAX_BACKLOG_IN_HOURS} hours behind; the events before were not sent");
    }
    let sent_from = cursor;
    let arrivals = Arrivals {
        clickhouse,
        project_id: destination.project_id,
        findings_only: destination.findings_only,
        excluded_products: vec![
            settings.siem.imported_product_name().to_string(),
            SETUP_TEST_PRODUCT_NAME.to_string(),
        ],
    };
    let mut total = SendResult::default();
    let mut stopped = StoppedAt::default();
    let mut is_out_of_time = false;
    let mut windows = 0;
    let mut read = 0;
    'windows: while cursor < until && windows < FORWARD_MAX_WINDOWS_PER_RUN {
        let window_end = (cursor + Duration::seconds(FORWARD_WINDOW_IN_SECONDS)).min(until);
        let resumed = std::mem::take(&mut resume);
        let mut processed = resumed.processed;
        let mut after = resumed.after;
        let mut is_done = false;
        if after.is_none() && processed > 0 {
            after = arrivals.place_of(cursor, window_end, processed).await?;
            is_done = after.is_none();
        }
        while !is_done {
            let place = |processed: u64, after: Option<ArrivalPlace>| StoppedAt {
                window_start: Some(cursor),
                processed,
                after,
            };
            is_out_of_time = Instant::now() >= deadline;
            if read >= FORWARD_MAX_EVENTS_PER_RUN || is_out_of_time {
                stopped = place(processed, after);
                break 'windows;
            }
            let rows = arrivals.page(cursor, window_end, after.as_ref()).await?;
            if rows.is_empty() {
                break;
            }
            read += rows.len();
            let records: Vec<SecurityEventRecord> = rows
                .iter()
                .map(|row| read_security_event_record(row, |text| parse_datetime_str(text).ok()))
                .collect();
            let sent = siems::send(transport, settings, &records, &send::RETRY_DELAYS).await?;
            total.sent += sent.sent;
            total.rejected += sent.rejected;
            if total.rejection_reason.is_empty() {
                total.rejection_reason = sent.rejection_reason;
            }
            let dealt_with = if sent.failure.is_empty() {
                rows.len()
            } else {
                sent.processed.min(rows.len())
            };
            processed += dealt_with as u64;
            if dealt_with > 0 {
                after = read_page_end(&rows[..dealt_with], &ORDER_COLUMNS, "security event")?;
            }
            if !sent.failure.is_empty() {
                total.failure = sent.failure;
                stopped = place(processed, after);
                break 'windows;
            }
            is_done = rows.len() < FORWARD_PAGE_SIZE;
        }
        cursor = window_end;
        windows += 1;
    }

    let mut result = Map::new();
    for (key, value) in [
        ("sent", json!(total.sent)),
        ("rejected", json!(total.rejected)),
        ("rejectionReason", json!(total.rejection_reason)),
        ("windows", json!(windows)),
        ("skippedBacklog", json!(skipped_backlog)),
        ("failure", json!(total.failure)),
        ("sentFrom", json!(iso(sent_from))),
        ("sentTo", json!(iso(cursor))),
    ] {
        result.insert(key.to_string(), value);
    }
    stopped.write(&mut result);
    sqlx::query(
        r#"UPDATE "SecurityEventDestination"
           SET "cursor" = $2, "lastAttemptAt" = $3, "lastSendResult" = $4, "lastError" = $5,
               "lastSentAt" = CASE WHEN $6 THEN $3 ELSE "lastSentAt" END, "updatedAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(destination.id)
    .bind(iso(cursor))
    .bind(now)
    .bind(Value::Object(result))
    .bind(Some(total.failure.clone()).filter(|failure| !failure.is_empty()))
    .bind(total.sent > 0)
    .execute(&deps.pool)
    .await
    .map_err(|e| format!("Where the send got to could not be written: {e}"))?;
    Ok((total, is_out_of_time))
}

/// A JSON object, or the text of one, as a column holds it.
fn object_of(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(object)) => object,
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or_default(),
        _ => Map::new(),
    }
}

/// A destination's settings from its row: the configuration, and the credentials decrypted
/// (`SecurityEventDestinationService.getSettings`).
pub fn settings_of_row(
    deps: &ExecutorDeps,
    row: &sqlx::postgres::PgRow,
) -> Result<DestinationSettings, String> {
    let provider: Option<String> = row.try_get("provider").ok().flatten();
    let siem = provider
        .as_deref()
        .and_then(Siem::parse)
        .ok_or_else(|| UNKNOWN_PROVIDER_MESSAGE.to_string())?;
    let stored: Option<String> = row.try_get("secrets").ok().flatten();
    let secrets = match stored.filter(|text| !text.is_empty()) {
        None => Map::new(),
        Some(text) => {
            let previous = deps.env.previous_encryption_secret();
            let plain =
                decrypt_with_rotation(&text, deps.service.encryption_secret(), previous.as_deref())
                    .unwrap_or(text);
            serde_json::from_str(&plain).map_err(|_| {
                "The destination's credentials could not be read. Enter them again.".to_string()
            })?
        }
    };
    Ok(DestinationSettings {
        siem,
        config: object_of(row.try_get("config").ok().flatten()),
        secrets,
    })
}

/// Records why a destination's run failed before it could send: its cursor stays.
async fn record_failure(deps: &ExecutorDeps, id: Uuid, error: &str) {
    tracing::error!(destination_id = %id, error = %error, "SecurityEventForwarder: a destination failed");
    let message: String = error.chars().take(1000).collect();
    let written = sqlx::query(
        r#"UPDATE "SecurityEventDestination"
           SET "lastAttemptAt" = $2, "lastError" = $3, "updatedAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(Utc::now())
    .bind(message)
    .execute(&deps.pool)
    .await;
    if let Err(error) = written {
        tracing::error!(destination_id = %id, error = %error, "SecurityEventForwarder: the failure could not be recorded");
    }
}

/// The projects that send their security events to a SIEM.
const PIPELINE: Pipeline = Pipeline {
    name: "SecurityEventForwarder",
    turned_on: r#"SELECT "projectId", '', "cursor", "lastAttemptAt"
        FROM "SecurityEventDestination"
        WHERE "isEnabled" = true AND "deletedAt" IS NULL
        ORDER BY "lastAttemptAt" ASC NULLS FIRST, "_id" ASC"#,
    table_of: |_| Some(SECURITY_EVENTS),
};

/// Sends each enabled destination the events that arrived since its last run, for every project
/// that got any, until the budget runs out.
///
/// # Errors
///
/// When the projects cannot be read, or ClickHouse is not reachable.
pub async fn forward_security_events(
    deps: &ExecutorDeps,
    transport: &dyn DestinationTransport,
    budget: std::time::Duration,
) -> Result<ForwardSummary, String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not reachable; no security event can be sent.")?;
    let turns = PIPELINE
        .run_round(deps, budget, |project_id, until| {
            forward_project(deps, clickhouse, transport, project_id, until)
        })
        .await?;
    let mut all = ForwardSummary::default();
    for one in turns {
        all.destinations += one.destinations;
        all.failed += one.failed;
        all.sent += one.sent;
        all.rejected += one.rejected;
    }
    Ok(all)
}

/// One project's turn, until `until`: a run of each of its enabled destinations, the longest
/// untried first (`forwardProject`).
async fn forward_project(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    transport: &dyn DestinationTransport,
    project_id: Uuid,
    until: Instant,
) -> Turn<ForwardSummary> {
    let mut turn = Turn::<ForwardSummary>::default();
    let done = &mut turn.done;
    let read = sqlx::query(
        r#"SELECT "_id", "provider", "config", "secrets", "sendScope", "cursor", "lastSendResult"
           FROM "SecurityEventDestination"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "lastAttemptAt" ASC NULLS FIRST, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await;
    let rows = match read {
        Ok(rows) => rows,
        Err(error) => {
            done.failed += 1;
            tracing::error!(%project_id, %error, "SecurityEventForwarder: the project's destinations could not be read");
            return turn;
        }
    };
    for row in &rows {
        if done.destinations > 0 && Instant::now() >= until {
            turn.has_more = true;
            break;
        }
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        done.destinations += 1;
        let sent = match settings_of_row(deps, row) {
            Err(error) => Err(error),
            Ok(settings) => {
                let scope: Option<String> = row.try_get("sendScope").ok().flatten();
                let destination = Destination {
                    id,
                    project_id,
                    settings,
                    findings_only: scope.as_deref() != Some("all-events"),
                    cursor: row.try_get("cursor").ok().flatten(),
                    last_send_result: object_of(row.try_get("lastSendResult").ok().flatten()),
                };
                let now = Utc::now();
                forward_destination(deps, clickhouse, transport, &destination, until, now).await
            }
        };
        match sent {
            Ok((sent, is_out_of_time)) => {
                done.sent += sent.sent;
                done.rejected += sent.rejected;
                done.failed += u64::from(!sent.failure.is_empty());
                turn.has_more |= is_out_of_time;
            }
            Err(error) => {
                done.failed += 1;
                record_failure(deps, id, &error).await;
            }
        }
    }
    turn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_goes_on_from_the_event_after_the_last_one_dealt_with() {
        let cursor = DateTime::<Utc>::UNIX_EPOCH + Duration::days(20_000);
        let stopped = StoppedAt {
            window_start: Some(cursor),
            processed: 12,
            after: Some(ArrivalPlace {
                created_at: cursor + Duration::seconds(3),
                keys: vec!["e-12".to_string()],
            }),
        };
        let mut result = Map::new();
        stopped.write(&mut result);
        assert_eq!(StoppedAt::read(&result, cursor), stopped);
        assert_eq!(
            StoppedAt::read(&result, cursor + Duration::minutes(5)),
            StoppedAt::default()
        );
    }
}
