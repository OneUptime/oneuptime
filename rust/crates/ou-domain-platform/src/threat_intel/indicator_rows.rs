//! A feed's indicators as ClickHouse keeps them (`ThreatIntelIndicatorItemV1`, Node's
//! `IndicatorRows` and the reads of `ThreatIntelIndicatorService` the poll makes): one row per
//! claim about a value - its identity (project, feed, value, STIX id), the claim (type, name,
//! confidence, labels), its validity, and the version that makes it the latest claim about the
//! value. Every read resolves an identity to its latest version.

use super::range_lengths;
use crate::security_event_rows::time_ordered_id;
use chrono::{DateTime, Utc};
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    ClickHouseInsertSettings, QuerySettings, Statement,
};
use serde_json::{json, Value};
use uuid::Uuid;

/// The table.
pub const INDICATOR_TABLE: &str = "ThreatIntelIndicatorItemV1";
/// Rows one statement inserts, at most (`INDICATOR_INSERT_BATCH_SIZE`).
pub const INDICATOR_INSERT_BATCH_SIZE: usize = 5000;
/// How long a read of the feed's rows may run (`maxExecutionTimeInSeconds: 30`).
const READ_SECONDS: u32 = 30;

/// One row, as every source writes it (`IndicatorRowInput`).
#[derive(Debug, Clone)]
pub struct IndicatorRow<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The feed.
    pub feed_id: Uuid,
    /// The feed's name.
    pub feed_name: &'a str,
    /// The STIX id the value is claimed under.
    pub stix_id: &'a str,
    /// What the value is.
    pub indicator_type: &'a str,
    /// The value.
    pub indicator_value: &'a str,
    /// The indicator's name.
    pub indicator_name: &'a str,
    /// How sure the feed is, 0 to 100.
    pub confidence: i64,
    /// Its labels.
    pub labels: &'a [String],
    /// From when the claim holds.
    pub valid_from: DateTime<Utc>,
    /// Until when.
    pub valid_until: DateTime<Utc>,
    /// Whether it is withdrawn.
    pub revoked: bool,
    /// Its version: the latest wins.
    pub version: u64,
    /// When ClickHouse may drop it.
    pub retention_date: DateTime<Utc>,
    /// When it is written.
    pub now: DateTime<Utc>,
}

/// `buildIndicatorRow`: the row, dates written as ClickHouse reads them.
pub fn indicator_row(row: &IndicatorRow<'_>) -> Value {
    json!({
        "_id": time_ordered_id(),
        "createdAt": format_clickhouse_datetime(row.now),
        "projectId": row.project_id.to_string(),
        "feedId": row.feed_id.to_string(),
        "feedName": row.feed_name,
        "stixId": row.stix_id,
        "indicatorType": row.indicator_type,
        "indicatorValue": row.indicator_value,
        "indicatorName": row.indicator_name,
        "confidence": row.confidence.clamp(0, 100),
        "stixLabels": row.labels,
        "validFrom": format_clickhouse_datetime64(row.valid_from),
        "validUntil": format_clickhouse_datetime64(row.valid_until),
        "revoked": row.revoked,
        "version": row.version,
        "retentionDate": format_clickhouse_datetime(row.retention_date),
    })
}

/// `insertJsonRows`: `rows` written, a batch of [`INDICATOR_INSERT_BATCH_SIZE`] at a time, and
/// every server told of the ranges among them ([`range_lengths`]).
///
/// # Errors
///
/// When ClickHouse refuses a batch: the batches before it are written.
pub async fn insert_indicator_rows(ch: &ClickHouseClient, rows: &[Value]) -> Result<(), String> {
    // Whatever `TELEMETRY_WAIT_FOR_ASYNC_INSERT` says: a server that is told of a range looks
    // for it right away.
    let once_stored = ClickHouseInsertSettings {
        wait_for_async_insert: true,
        ..ch.insert_settings().clone()
    };
    for batch in rows.chunks(INDICATOR_INSERT_BATCH_SIZE) {
        let mut body = String::new();
        for row in batch {
            body.push_str(&row.to_string());
            body.push('\n');
        }
        // The next poll reads the feed again from where the last one stored did.
        let written = ch.insert_json_each_row_bytes_with_settings(
            INDICATOR_TABLE,
            body.as_bytes(),
            &once_stored,
        );
        of_kept_rows(written)
            .await
            .map_err(|error| format!("Threat intel indicators could not be written: {error}"))?;
        range_lengths::installed().stored(batch).await;
    }
    Ok(())
}

fn settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(READ_SECONDS),
        ..QuerySettings::default()
    }
}

/// A text of a row ClickHouse returned.
fn text_of(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// A number of a row ClickHouse returned: a 64-bit one comes as text.
fn number_of(row: &Value, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// A value the feed holds under one identity (`findActiveValuesForFeed`'s rows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldValue {
    /// The value.
    pub indicator_value: String,
    /// Its type, as its latest version says.
    pub indicator_type: String,
}

/// `findActiveValuesForFeed`: the values of one of a feed's identities (a list feed's one STIX
/// id) active at `now`, each at its latest version.
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn active_values_for_feed(
    ch: &ClickHouseClient,
    (project_id, feed_id): (Uuid, Uuid),
    stix_id: &str,
    now: DateTime<Utc>,
    limit: usize,
) -> Result<Vec<HeldValue>, String> {
    let mut statement = Statement::from_sql(
        "SELECT indicatorValue, \
         argMax(indicatorType, version) AS indicatorTypeLatest, \
         argMax(revoked, version) AS revokedLatest, \
         argMax(validFrom, version) AS validFromLatest, \
         argMax(validUntil, version) AS validUntilLatest FROM ",
    );
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(".{INDICATOR_TABLE} WHERE projectId = "));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND feedId = ");
    statement.push_param(ChParamType::String, feed_id.to_string());
    statement.push_sql(" AND stixId = ");
    statement.push_param(ChParamType::String, stix_id);
    statement
        .push_sql(" GROUP BY indicatorValue HAVING revokedLatest = false AND validFromLatest <= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    statement.push_sql(" AND validUntilLatest > ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    statement.push_sql(&format!(" LIMIT {limit}"));
    let rows = ch
        .query_statement_json_values(&statement, &settings())
        .await
        .map_err(|error| format!("The feed's indicators could not be read: {error}"))?;
    Ok(rows
        .iter()
        .map(|row| HeldValue {
            indicator_value: text_of(row, "indicatorValue"),
            indicator_type: text_of(row, "indicatorTypeLatest"),
        })
        .collect())
}

/// The latest stored version of one identity (`StoredIndicatorVersion`).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredVersion {
    /// Its STIX id.
    pub stix_id: String,
    /// Its value.
    pub indicator_value: String,
    /// Its type.
    pub indicator_type: String,
    /// Its name.
    pub indicator_name: String,
    /// Its confidence.
    pub confidence: i64,
    /// Its version.
    pub version: u64,
    /// From when it holds, as ClickHouse wrote it.
    pub valid_from: String,
    /// Until when, as ClickHouse wrote it.
    pub valid_until: String,
    /// The latest retention of any of its rows, as ClickHouse wrote it.
    pub retention_date: String,
    /// Whether its latest version is withdrawn.
    pub revoked: bool,
}

/// `findLatestVersionsByStixIds`: the latest stored version of every identity of these STIX
/// objects in one feed - revoked or not, active or not. Read from the primary: what is written
/// next follows them.
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn latest_versions_by_stix_ids(
    ch: &ClickHouseClient,
    (project_id, feed_id): (Uuid, Uuid),
    stix_ids: &[String],
) -> Result<Vec<StoredVersion>, String> {
    if stix_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut statement = Statement::from_sql(
        "SELECT stixId, indicatorValue, \
         argMax(indicatorType, version) AS indicatorTypeLatest, \
         argMax(indicatorName, version) AS indicatorNameLatest, \
         argMax(confidence, version) AS confidenceLatest, \
         max(version) AS versionLatest, \
         argMax(validFrom, version) AS validFromLatest, \
         argMax(validUntil, version) AS validUntilLatest, \
         argMax(revoked, version) AS revokedLatest, \
         max(retentionDate) AS retentionDateHighest FROM ",
    );
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(".{INDICATOR_TABLE} WHERE projectId = "));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND feedId = ");
    statement.push_param(ChParamType::String, feed_id.to_string());
    statement.push_sql(" AND stixId IN ");
    statement.push_text_in_list(stix_ids, true);
    statement.push_sql(" GROUP BY stixId, indicatorValue");
    let rows = ch
        .reading_from_primary()
        .query_statement_json_values(&statement, &settings())
        .await
        .map_err(|error| format!("The feed's stored indicators could not be read: {error}"))?;
    Ok(rows
        .iter()
        .map(|row| StoredVersion {
            stix_id: text_of(row, "stixId"),
            indicator_value: text_of(row, "indicatorValue"),
            indicator_type: text_of(row, "indicatorTypeLatest"),
            indicator_name: text_of(row, "indicatorNameLatest"),
            confidence: number_of(row, "confidenceLatest") as i64,
            version: number_of(row, "versionLatest") as u64,
            valid_from: text_of(row, "validFromLatest"),
            valid_until: text_of(row, "validUntilLatest"),
            retention_date: text_of(row, "retentionDateHighest"),
            revoked: matches!(
                row.get("revokedLatest"),
                Some(Value::Bool(true))
            ) || matches!(row.get("revokedLatest"), Some(Value::Number(n)) if n.as_u64() == Some(1))
                || matches!(row.get("revokedLatest"), Some(Value::String(s)) if s == "1" || s == "true"),
        })
        .collect())
}
