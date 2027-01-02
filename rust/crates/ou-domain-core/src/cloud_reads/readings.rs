//! A resource's readings, from what a cloud connection's read brought in (Node's
//! `CloudResourceReadings.ts`, #14927).
//!
//! A read hands the metrics ingest its metrics as OTLP/JSON. After it does, the read keeps - for
//! each resource the metrics are about - the newest value of each metric the resource's type is
//! judged by or its page leads with ([`super::health`]), on the resource's row: its readings
//! (`cloudReadings`), when they were written (`cloudReadingsAt`), and the severity of what its
//! rules find in them (`healthSeverity`).
//!
//! Only the resources linked to the connection are written. A resource the read brought no
//! reading for keeps the ones it had; once they are an hour old they are no longer judged, and
//! its severity is cleared. A resource the read did bring readings for keeps of the ones it had
//! each read less often than every read while its datapoint is younger than its hold. Its row is
//! written only when what it says changes, or once its last write is
//! [`CLOUD_READINGS_REFRESH_MS`] old ([`write_reason`], #12356).

use super::aws_catalog;
use super::health::{
    find_problems, hold_ms, is_highest_of_its_series, is_reading_key_of_type, property_paths,
    read_readings, reading_at, reading_key, readings_json, readings_stale_ms, severity,
    with_held_readings, Reading, Readings, Severity,
};
use chrono::{DateTime, Duration, Utc};
use ou_telemetry::cloud_stream_readings::StreamedCollectedReadings;
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use ou_telemetry::otlp_codec::{decode_metrics_json, flatten_attributes, OtlpMetricData};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Rows written in one statement at most (`CLOUD_READINGS_WRITE_BATCH_SIZE`).
pub const CLOUD_READINGS_WRITE_BATCH_SIZE: usize = 500;
/// How long a row's readings stand while nothing they say changes (`CLOUD_READINGS_REFRESH_MS`).
pub const CLOUD_READINGS_REFRESH_MS: i64 = 20 * 60 * 1000;
/// How far a reading moves from the value its row holds before the row is written ahead of
/// its refresh (`CLOUD_READING_MOVED_SHARE`).
pub const CLOUD_READING_MOVED_SHARE: f64 = 0.5;

/// What a read brought of one resource (`CollectedCloudReadings`).
#[derive(Debug, Clone, PartialEq)]
pub struct Collected {
    /// `aws`, `azure` or `gcp`.
    pub provider: String,
    /// Its type.
    pub resource_type: String,
    /// Its readings.
    pub readings: Readings,
}

/// What a write did (`CloudReadingsWriteResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteResult {
    /// Resources whose readings were written.
    pub written: usize,
    /// Resources the read brought readings for whose rows already said what they say.
    pub unchanged: usize,
    /// Of the resources the read judged, written or not, those whose rules found something.
    pub needing_attention: usize,
    /// Resources whose stale severity was cleared.
    pub cleared: usize,
}

/// What tells one split series of a resource's metric from the others: the values of its split
/// dimensions (a Service Bus queue's `metadata_entityname`), "" for one split by nothing
/// (`getSplitSeriesSignature`).
fn split_series_signature(attributes: &BTreeMap<String, String>) -> String {
    let mut parts: Vec<String> = attributes
        .iter()
        .filter(|(key, _)| key.starts_with("metadata_"))
        .map(|(key, value)| format!("{key}={}", value.to_lowercase()))
        .collect();
    parts.sort();
    parts.join("\n")
}

/// What tells apart the series of one AWS resource's count that add up to its whole: the
/// values of the dimensions it is published on (`getAwsAdditiveSeriesSignature`). "" for a
/// level's (an Average, a Maximum, a Minimum), and for a metric no key metric is.
fn aws_additive_series_signature(
    metric_name: &str,
    attributes: &BTreeMap<String, String>,
) -> String {
    let Some(key_metric) = aws_key_metric_of_stored_name(metric_name) else {
        return String::new();
    };
    if key_metric.statistic != "Sum" && key_metric.statistic != "SampleCount" {
        return String::new();
    }
    let mut parts: Vec<String> = attributes
        .iter()
        .filter_map(|(key, value)| {
            let dimension = key.strip_prefix("Dimensions.")?;
            Some(format!(
                "{}={}",
                dimension.to_lowercase(),
                value.to_lowercase()
            ))
        })
        .collect();
    parts.sort();
    parts.join("\n")
}

/// The key metric a stored AWS name is of (`getAwsKeyMetricOfStoredName`).
fn aws_key_metric_of_stored_name(metric_name: &str) -> Option<&'static aws_catalog::AwsKeyMetric> {
    let name = metric_name.trim().to_lowercase();
    let rest = name.strip_prefix("amazonaws.com/")?;
    aws_catalog::key_metrics().iter().find_map(|namespace| {
        let metric = rest.strip_prefix(&format!("{}/", namespace.namespace.to_lowercase()))?;
        namespace
            .metrics
            .iter()
            .find(|candidate| candidate.metric_name.to_lowercase() == metric)
    })
}

/// A datapoint's time in milliseconds, from its OTLP nanoseconds.
fn datapoint_time_ms(time_unix_nano: u64) -> Option<i64> {
    let ms = i64::try_from(time_unix_nano / 1_000_000).ok()?;
    (ms > 0).then_some(ms)
}

/// The readings of every resource the payloads are about, by the resource's identifier
/// (`collectCloudResourceReadings`): for each metric its type keeps, the value of its newest
/// datapoint. A metric read split by a dimension - a namespace's, one series per queue - reads
/// the sum of its series at that newest time, as does an AWS count published only per part of
/// its resource; one read as its fullest part - an Ops Agent's disk use - reads the highest of
/// them. A datapoint whose resource cannot be told is left out, as the ingest leaves its
/// resource.
pub fn collect<P: Borrow<Value>>(
    payloads: impl IntoIterator<Item = P>,
) -> HashMap<String, Collected> {
    let mut collected: HashMap<String, Collected> = HashMap::new();
    // Per resource and reading, the split series already summed into its newest value.
    let mut summed_series: HashMap<String, HashSet<String>> = HashMap::new();
    for payload in payloads {
        let Ok(request) = decode_metrics_json(payload.borrow().to_string().as_bytes()) else {
            continue;
        };
        for resource_metrics in &request.resource_metrics {
            for scope_metrics in &resource_metrics.scope_metrics {
                for metric in &scope_metrics.metrics {
                    if metric.name.is_empty() {
                        continue;
                    }
                    let points = match &metric.data {
                        OtlpMetricData::Gauge(points) => points,
                        OtlpMetricData::Sum { data_points, .. } => data_points,
                        _ => continue,
                    };
                    for point in points {
                        let (Some(time_ms), Some(value)) = (
                            datapoint_time_ms(point.time_unix_nano),
                            point
                                .value
                                .map(|value| value.as_f64())
                                .filter(|value| value.is_finite()),
                        ) else {
                            continue;
                        };
                        let attributes = flatten_attributes(
                            resource_metrics.resource.as_ref(),
                            scope_metrics.scope.as_ref(),
                            &point.attributes,
                        );
                        let Some(resource) = MonitoredResource::of(&metric.name, &attributes)
                        else {
                            continue;
                        };
                        let identifier = resource.identifier().to_lowercase();
                        let provider = resource.provider;
                        let Some(key) = reading_key(provider, &metric.name) else {
                            continue;
                        };
                        // What the health rules judge and the page leads with, and every metric
                        // a recommended monitor of the type reads.
                        if !is_reading_key_of_type(provider, &resource.resource_type, &key) {
                            continue;
                        }
                        let entry =
                            collected
                                .entry(identifier.clone())
                                .or_insert_with(|| Collected {
                                    provider: provider.to_string(),
                                    resource_type: resource.resource_type.clone(),
                                    readings: Readings::new(),
                                });
                        let summed_key = format!("{identifier}\n{key}");
                        let series = if provider == "aws" {
                            aws_additive_series_signature(&metric.name, &attributes)
                        } else {
                            split_series_signature(&attributes)
                        };
                        let existing = entry.readings.get(&key).cloned();
                        let existing_ms = existing
                            .as_ref()
                            .and_then(|reading| {
                                ou_security::log_parsers::js::js_date_parse(&reading.time)
                            })
                            .map(|at| at.timestamp_millis());
                        // The newest datapoint wins; of two at one time, the first read - but
                        // split series of one time add up, and a metric read as its fullest part
                        // keeps the highest.
                        if let (Some(existing), Some(existing_ms)) = (&existing, existing_ms) {
                            if existing_ms == time_ms {
                                if is_highest_of_its_series(provider, &key) {
                                    if value > existing.value {
                                        entry.readings.insert(
                                            key,
                                            reading_at(value, time_ms, existing.metric.clone()),
                                        );
                                    }
                                    continue;
                                }
                                let summed = summed_series.get_mut(&summed_key);
                                if let Some(summed) = summed {
                                    if !series.is_empty()
                                        && !summed.contains("")
                                        && summed.insert(series)
                                    {
                                        entry.readings.insert(
                                            key,
                                            reading_at(
                                                existing.value + value,
                                                time_ms,
                                                existing.metric.clone(),
                                            ),
                                        );
                                    }
                                }
                                continue;
                            }
                        }
                        if existing_ms.is_none_or(|existing_ms| existing_ms < time_ms) {
                            summed_series.insert(summed_key, HashSet::from([series]));
                            // An Azure metric's stored name says the aggregation its key leaves
                            // out, which a monitor of it must read.
                            entry.readings.insert(
                                key,
                                reading_at(
                                    value,
                                    time_ms,
                                    (provider == "azure").then(|| metric.name.clone()),
                                ),
                            );
                        }
                    }
                }
            }
        }
    }
    collected
}

/// Whether a value moved [`CLOUD_READING_MOVED_SHARE`] or more from the one held.
fn has_moved(held: f64, current: f64) -> bool {
    if held == current {
        return false;
    }
    if !held.is_finite() || !current.is_finite() {
        return true;
    }
    (held - current).abs() >= CLOUD_READING_MOVED_SHARE * held.abs().max(current.abs())
}

/// Why a read writes a resource's row (`CloudReadingsWriteReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteReason {
    /// The row holds no readings written at a known time.
    Unwritten,
    /// Its readings were written [`CLOUD_READINGS_REFRESH_MS`] ago or more.
    Refresh,
    /// The severity it is stored with changes.
    Severity,
    /// What its rules find changes.
    Findings,
    /// A reading comes or goes.
    Readings,
    /// The name a reading's metric is stored under changes.
    Metric,
    /// A reading read less often than every read has a newer datapoint.
    Held,
    /// A reading moved [`CLOUD_READING_MOVED_SHARE`] or more.
    Moved,
}

/// What the row holds, as a write compares it.
#[derive(Debug, Clone, Default)]
pub struct Held {
    /// Its readings.
    pub readings: Readings,
    /// When they were written.
    pub readings_at: Option<DateTime<Utc>>,
    /// The severity stored with them.
    pub severity: Option<Severity>,
}

/// Why a read writes a resource's row, or `None` when the row already says what the read would
/// write (`getCloudReadingsWriteReason`, #12356).
pub fn write_reason(
    provider: &str,
    resource_type: &str,
    held: &Held,
    readings: &Readings,
    severity: Option<Severity>,
    properties: Option<&Value>,
    now: DateTime<Utc>,
) -> Option<WriteReason> {
    let Some(readings_at) = held.readings_at else {
        return Some(WriteReason::Unwritten);
    };
    if (now - readings_at).num_milliseconds() >= CLOUD_READINGS_REFRESH_MS {
        return Some(WriteReason::Refresh);
    }
    if held.severity != severity {
        return Some(WriteReason::Severity);
    }
    if find_problems(provider, resource_type, &held.readings, properties)
        != find_problems(provider, resource_type, readings, properties)
    {
        return Some(WriteReason::Findings);
    }
    if held.readings.keys().ne(readings.keys()) {
        return Some(WriteReason::Readings);
    }
    let mut moved = false;
    for (key, reading) in readings {
        let Some(kept) = held.readings.get(key) else {
            return Some(WriteReason::Readings);
        };
        if kept.metric.as_deref().unwrap_or("") != reading.metric.as_deref().unwrap_or("") {
            return Some(WriteReason::Metric);
        }
        // A reading kept between its reads is kept from its newest datapoint, or its hold
        // would end before the next one comes.
        let newer = ou_security::log_parsers::js::js_date_parse(&reading.time)
            > ou_security::log_parsers::js::js_date_parse(&kept.time);
        if hold_ms(provider, resource_type, key).is_some() && newer {
            return Some(WriteReason::Held);
        }
        if has_moved(kept.value, reading.value) {
            moved = true;
        }
    }
    moved.then_some(WriteReason::Moved)
}

/// One row the write judged.
struct Judged {
    id: Uuid,
    provider: String,
    resource_type: String,
    held: Held,
    collected: Readings,
}

/// Writes what a read collected onto the connection's resources, and clears the severity of the
/// ones whose readings went stale (`CloudResourceReadingsWriter.write`). A failure is logged, and
/// a resource whose readings cannot be written keeps the old ones, which go stale.
pub async fn write(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    collected: &HashMap<String, Collected>,
    written_at: DateTime<Utc>,
) -> WriteResult {
    match try_write(pool, project_id, connection_id, collected, written_at).await {
        Ok(result) => result,
        Err(error) => {
            tracing::error!(
                "Cloud connection {connection_id}: its resources' readings could not be written: {error}"
            );
            WriteResult::default()
        }
    }
}

/// Converts settled AWS stream readings (`CloudStreamReadings.load`) into [`Collected`] entries
/// ready to merge with a connection read's own readings.
pub fn from_streamed(
    streamed: HashMap<String, StreamedCollectedReadings>,
) -> HashMap<String, Collected> {
    streamed
        .into_iter()
        .map(|(identifier, entry)| {
            let readings: Readings = entry
                .readings
                .into_iter()
                .map(|(key, value)| {
                    (
                        key,
                        Reading {
                            value: value.value,
                            time: value.time,
                            metric: None,
                        },
                    )
                })
                .collect();
            (
                identifier,
                Collected {
                    provider: entry.provider,
                    resource_type: entry.resource_type,
                    readings,
                },
            )
        })
        .collect()
}

/// Two collections of readings as one, by resource (`mergeCollectedReadings`): of a reading both
/// have, the newer timestamp wins — a read's and a stream's of one resource stand side by side.
pub fn merge_collected_readings(
    first: &HashMap<String, Collected>,
    second: &HashMap<String, Collected>,
) -> HashMap<String, Collected> {
    let mut merged = first.clone();
    for (identifier, entry) in second {
        let Some(existing) = merged.get_mut(identifier) else {
            merged.insert(identifier.clone(), entry.clone());
            continue;
        };
        for (key, reading) in &entry.readings {
            let is_newer = match existing.readings.get(key) {
                None => true,
                Some(known) => {
                    ou_security::log_parsers::js::js_date_parse(&known.time)
                        < ou_security::log_parsers::js::js_date_parse(&reading.time)
                }
            };
            if is_newer {
                existing.readings.insert(key.clone(), reading.clone());
            }
        }
    }
    merged
}

/// What a read's payloads say of each resource, written (`writeFromPayloads`).
#[cfg(any(test, feature = "testkit"))]
pub async fn write_from_payloads(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    payloads: &[Value],
    written_at: DateTime<Utc>,
) -> WriteResult {
    write(
        pool,
        project_id,
        connection_id,
        &collect(payloads),
        written_at,
    )
    .await
}

/// What a read's payloads were found to say ([`collect`]) and a streaming AWS account's
/// readings, merged and written (`mergeCollectedReadings` + `CloudResourceReadingsWriter.write`).
pub async fn write_collected_with_streamed(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    from_read: HashMap<String, Collected>,
    streamed: HashMap<String, StreamedCollectedReadings>,
    written_at: DateTime<Utc>,
) -> WriteResult {
    let collected = if streamed.is_empty() {
        from_read
    } else {
        merge_collected_readings(&from_read, &from_streamed(streamed))
    };
    write(pool, project_id, connection_id, &collected, written_at).await
}

async fn try_write(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    collected: &HashMap<String, Collected>,
    written_at: DateTime<Utc>,
) -> Result<WriteResult, sqlx::Error> {
    let mut result = WriteResult::default();
    if !collected.is_empty() {
        // By their names: the connection may have thousands that are long gone.
        let identifiers: Vec<&str> = collected.keys().map(String::as_str).collect();
        let mut rows = Vec::with_capacity(identifiers.len());
        for batch in identifiers.chunks(CLOUD_READINGS_WRITE_BATCH_SIZE) {
            let found = sqlx::query(
                r#"SELECT "_id", COALESCE("resourceIdentifier", '') AS "resourceIdentifier",
                          COALESCE("cloudProvider", '') AS "cloudProvider",
                          COALESCE("cloudResourceType", '') AS "cloudResourceType",
                          "cloudReadings", "cloudReadingsAt", "healthSeverity"
                   FROM "CloudResource"
                   WHERE "projectId" = $1 AND "cloudConnectionId" = $2
                     AND LOWER("resourceIdentifier") = ANY($3::text[])
                     AND "cloudResourceKind" = 'resource' AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(connection_id)
            .bind(batch)
            .fetch_all(pool)
            .await?;
            rows.extend(found);
        }
        let mut judged: Vec<Judged> = Vec::new();
        for row in &rows {
            let identifier: String = row.try_get("resourceIdentifier")?;
            let Some(entry) = collected.get(&identifier.to_lowercase()) else {
                continue;
            };
            let provider: String = row.try_get("cloudProvider")?;
            let resource_type: String = row.try_get("cloudResourceType")?;
            let readings: Option<Value> = row.try_get("cloudReadings")?;
            let severity: Option<String> = row.try_get("healthSeverity")?;
            judged.push(Judged {
                id: row.try_get("_id")?,
                provider: if provider.is_empty() {
                    entry.provider.clone()
                } else {
                    provider
                },
                resource_type: if resource_type.is_empty() {
                    entry.resource_type.clone()
                } else {
                    resource_type
                },
                held: Held {
                    readings: read_readings(readings.as_ref()),
                    readings_at: row.try_get("cloudReadingsAt")?,
                    severity: severity.as_deref().and_then(Severity::parse),
                },
                collected: entry.readings.clone(),
            });
        }
        // A row's properties, only where its type's rules read them.
        let with_properties: Vec<Uuid> = judged
            .iter()
            .filter(|item| !property_paths(&item.provider, &item.resource_type).is_empty())
            .map(|item| item.id)
            .collect();
        let mut properties: HashMap<Uuid, Value> = HashMap::new();
        for batch in with_properties.chunks(CLOUD_READINGS_WRITE_BATCH_SIZE) {
            let rows = sqlx::query(
                r#"SELECT "_id", "cloudProperties" FROM "CloudResource"
                   WHERE "projectId" = $1 AND "_id" = ANY($2)"#,
            )
            .bind(project_id)
            .bind(batch)
            .fetch_all(pool)
            .await?;
            for row in rows {
                if let Some(value) = row.try_get::<Option<Value>, _>("cloudProperties")? {
                    properties.insert(row.try_get("_id")?, value);
                }
            }
        }
        let mut pending: Vec<(Uuid, String, Option<String>)> = Vec::new();
        for item in &judged {
            let readings = with_held_readings(
                &item.provider,
                &item.resource_type,
                &item.held.readings,
                &item.collected,
                written_at,
            );
            let properties = properties.get(&item.id);
            let found = severity(&item.provider, &item.resource_type, &readings, properties);
            if found.is_some() {
                result.needing_attention += 1;
            }
            if write_reason(
                &item.provider,
                &item.resource_type,
                &item.held,
                &readings,
                found,
                properties,
                written_at,
            )
            .is_none()
            {
                result.unchanged += 1;
                continue;
            }
            pending.push((
                item.id,
                readings_json(&readings).to_string(),
                found.map(|severity| severity.as_str().to_string()),
            ));
        }
        for batch in pending.chunks(CLOUD_READINGS_WRITE_BATCH_SIZE) {
            let ids: Vec<Uuid> = batch.iter().map(|(id, _, _)| *id).collect();
            let readings: Vec<String> = batch
                .iter()
                .map(|(_, readings, _)| readings.clone())
                .collect();
            let severities: Vec<Option<String>> = batch
                .iter()
                .map(|(_, _, severity)| severity.clone())
                .collect();
            let written = sqlx::query(
                r#"UPDATE "CloudResource" AS resource
                   SET "cloudReadings" = reading."readings"::jsonb,
                       "cloudReadingsAt" = $2,
                       "healthSeverity" = reading."severity"
                   FROM unnest($3::uuid[], $4::text[], $5::text[])
                     AS reading("id", "readings", "severity")
                   WHERE resource."_id" = reading."id"
                     AND resource."projectId" = $1
                     AND resource."deletedAt" IS NULL
                   RETURNING resource."_id""#,
            )
            .bind(project_id)
            .bind(written_at)
            .bind(&ids)
            .bind(&readings)
            .bind(&severities)
            .fetch_all(pool)
            .await?;
            result.written += written.len();
        }
    }
    let cleared = sqlx::query(
        r#"UPDATE "CloudResource"
           SET "healthSeverity" = NULL
           WHERE "projectId" = $1
             AND "cloudConnectionId" = $2
             AND "healthSeverity" IS NOT NULL
             AND ("cloudReadingsAt" IS NULL OR "cloudReadingsAt" < $3)
             AND "deletedAt" IS NULL
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(connection_id)
    .bind(written_at - Duration::milliseconds(readings_stale_ms()))
    .fetch_all(pool)
    .await?;
    result.cleared = cleared.len();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn nanos(text: &str) -> String {
        (at(text).timestamp_millis() * 1_000_000).to_string()
    }

    fn attribute(key: &str, value: &str) -> Value {
        json!({ "key": key, "value": { "stringValue": value } })
    }

    /// An EC2 instance's metrics, as the read writes them.
    fn ec2_payload(points: &[(&str, &str, f64)]) -> Value {
        let metrics: Vec<Value> = points
            .iter()
            .map(|(name, time, value)| {
                json!({
                    "name": format!("amazonaws.com/AWS/EC2/{name}"),
                    "unit": "Count",
                    "gauge": { "dataPoints": [{
                        "timeUnixNano": nanos(time),
                        "asDouble": value,
                        "attributes": [
                            attribute("Namespace", "AWS/EC2"),
                            attribute("MetricName", name),
                            { "key": "Dimensions", "value": { "kvlistValue": { "values": [
                                attribute("InstanceId", "i-0abc123def4567890")
                            ]}}}
                        ]
                    }]}
                })
            })
            .collect();
        json!({ "resourceMetrics": [{
            "resource": { "attributes": [
                attribute("cloud.provider", "aws"),
                attribute("cloud.account.id", "123456789012"),
                attribute("cloud.region", "eu-west-1"),
            ]},
            "scopeMetrics": [{ "metrics": metrics }]
        }]})
    }

    #[test]
    fn the_newest_value_of_each_metric_the_type_keeps_is_its_reading() {
        let collected = collect(&[ec2_payload(&[
            ("StatusCheckFailed", "2026-12-18T09:55:00Z", 0.0),
            ("StatusCheckFailed", "2026-12-18T10:00:00Z", 1.0),
            ("CPUUtilization", "2026-12-18T10:00:00Z", 42.5),
            // Not kept: no rule, headline or monitor of an instance reads it.
            ("DiskReadOps", "2026-12-18T10:00:00Z", 9.0),
        ])]);
        assert_eq!(collected.len(), 1, "{collected:?}");
        let Some(entry) = collected.values().next() else {
            return;
        };
        assert_eq!(entry.resource_type, "AWS::EC2::Instance");
        let status = entry.readings.get("aws/ec2/statuscheckfailed");
        assert_eq!(status.map(|reading| reading.value), Some(1.0));
        assert_eq!(
            status.map(|reading| reading.time.as_str()),
            Some("2026-12-18T10:00:00.000Z")
        );
        assert!(entry.readings.contains_key("aws/ec2/cpuutilization"));
        assert!(!entry.readings.contains_key("aws/ec2/diskreadops"));
    }

    #[test]
    fn a_row_is_written_when_what_it_says_changes_or_its_refresh_is_due() {
        let now = at("2026-12-18T10:10:00Z");
        let readings = |value: f64| -> Readings {
            Readings::from([(
                "aws/ec2/cpuutilization".to_string(),
                reading_at(value, at("2026-12-18T10:00:00Z").timestamp_millis(), None),
            )])
        };
        let held = |value: f64, written: &str, severity: Option<Severity>| Held {
            readings: readings(value),
            readings_at: Some(at(written)),
            severity,
        };
        let reason = |held: &Held, value: f64, severity: Option<Severity>| {
            write_reason(
                "aws",
                "AWS::EC2::Instance",
                held,
                &readings(value),
                severity,
                None,
                now,
            )
        };
        assert_eq!(
            write_reason(
                "aws",
                "AWS::EC2::Instance",
                &Held::default(),
                &readings(1.0),
                None,
                None,
                now
            ),
            Some(WriteReason::Unwritten)
        );
        assert_eq!(
            reason(&held(40.0, "2026-12-18T09:40:00Z", None), 40.0, None),
            Some(WriteReason::Refresh)
        );
        assert_eq!(
            reason(
                &held(40.0, "2026-12-18T10:00:00Z", None),
                40.0,
                Some(Severity::Warning)
            ),
            Some(WriteReason::Severity)
        );
        assert_eq!(
            reason(&held(40.0, "2026-12-18T10:00:00Z", None), 45.0, None),
            None
        );
        assert_eq!(
            reason(&held(40.0, "2026-12-18T10:00:00Z", None), 90.0, None),
            Some(WriteReason::Moved)
        );
        assert!(has_moved(0.0, 1.0));
        assert!(!has_moved(10.0, 14.0));
    }

    #[tokio::test]
    async fn readings_collect_merge_write_reasons_and_pg_write_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. collect: invalid payload, empty metric, histogram skipped, zero timestamp, AWS additive Sum series, Azure split metadata_ series
        let ts_ns = at("2026-12-18T10:00:00Z")
            .timestamp_nanos_opt()
            .ok_or("ts")? as u64;
        let sqs_payload = json!({
            "resourceMetrics": [{
                "resource": {
                    "attributes": [
                        {"key": "cloud.provider", "value": {"stringValue": "aws"}},
                        {"key": "cloud.account.id", "value": {"stringValue": "111122223333"}},
                        {"key": "cloud.region", "value": {"stringValue": "us-east-1"}}
                    ]
                },
                "scopeMetrics": [{
                    "metrics": [
                        {"name": "", "gauge": {"dataPoints": []}},
                        {"name": "amazonaws.com/AWS/SQS/ApproximateNumberOfMessagesVisible", "histogram": {"dataPoints": []}},
                        {
                            "name": "amazonaws.com/AWS/SQS/NumberOfMessagesSent",
                            "sum": {
                                "dataPoints": [
                                    {
                                        "timeUnixNano": "0",
                                        "asDouble": 1.0,
                                        "attributes": [
                                            {"key": "Namespace", "value": {"stringValue": "AWS/SQS"}},
                                            {"key": "MetricName", "value": {"stringValue": "NumberOfMessagesSent"}},
                                            {"key": "Dimensions", "value": {"kvlistValue": {"values": [
                                                {"key": "QueueName", "value": {"stringValue": "q1"}}
                                            ]}}}
                                        ]
                                    },
                                    {
                                        "timeUnixNano": ts_ns.to_string(),
                                        "asDouble": 10.0,
                                        "attributes": [
                                            {"key": "Namespace", "value": {"stringValue": "AWS/SQS"}},
                                            {"key": "MetricName", "value": {"stringValue": "NumberOfMessagesSent"}},
                                            {"key": "Dimensions", "value": {"kvlistValue": {"values": [
                                                {"key": "QueueName", "value": {"stringValue": "q1"}},
                                                {"key": "Part", "value": {"stringValue": "a"}}
                                            ]}}}
                                        ]
                                    },
                                    {
                                        "timeUnixNano": ts_ns.to_string(),
                                        "asDouble": 15.0,
                                        "attributes": [
                                            {"key": "Namespace", "value": {"stringValue": "AWS/SQS"}},
                                            {"key": "MetricName", "value": {"stringValue": "NumberOfMessagesSent"}},
                                            {"key": "Dimensions", "value": {"kvlistValue": {"values": [
                                                {"key": "QueueName", "value": {"stringValue": "q1"}},
                                                {"key": "Part", "value": {"stringValue": "b"}}
                                            ]}}}
                                        ]
                                    }
                                ]
                            }
                        }
                    ]
                }]
            }]
        });
        let azure_sb_payload = json!({
            "resourceMetrics": [{
                "resource": {
                    "attributes": [
                        {"key": "cloud.provider", "value": {"stringValue": "azure"}},
                        {"key": "cloud.account.id", "value": {"stringValue": "sub-1"}},
                        {"key": "cloud.region", "value": {"stringValue": "eastus"}},
                        {"key": "azuremonitor.resource_id", "value": {"stringValue": "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.ServiceBus/namespaces/ns1"}},
                        {"key": "type", "value": {"stringValue": "Microsoft.ServiceBus/namespaces"}},
                        {"key": "name", "value": {"stringValue": "ns1"}}
                    ]
                },
                "scopeMetrics": [{
                    "metrics": [{
                        "name": "azure.servicebus.messages.active",
                        "gauge": {
                            "dataPoints": [
                                {
                                    "timeUnixNano": ts_ns.to_string(),
                                    "asDouble": 4.0,
                                    "attributes": [{"key": "metadata_entityname", "value": {"stringValue": "orders"}}]
                                },
                                {
                                    "timeUnixNano": ts_ns.to_string(),
                                    "asDouble": 6.0,
                                    "attributes": [{"key": "metadata_entityname", "value": {"stringValue": "billing"}}]
                                }
                            ]
                        }
                    }]
                }]
            }]
        });
        let collected = collect(&[json!("not-otlp"), sqs_payload.clone(), azure_sb_payload]);
        assert!(!collected.is_empty());

        // 2. split_series_signature & aws_additive_series_signature & has_moved non-finite
        let mut attrs = BTreeMap::new();
        attrs.insert("metadata_b".into(), "Two".into());
        attrs.insert("metadata_a".into(), "One".into());
        assert_eq!(
            split_series_signature(&attrs),
            "metadata_a=one\nmetadata_b=two"
        );
        assert_eq!(
            aws_additive_series_signature("amazonaws.com/AWS/Unknown/Nope", &attrs),
            ""
        );
        assert_eq!(
            aws_additive_series_signature("amazonaws.com/AWS/EC2/CPUUtilization", &attrs),
            ""
        );
        assert!(has_moved(f64::NAN, 1.0));
        assert!(!has_moved(5.0, 5.0));

        // 3. write_reason: Findings, Readings key mismatch, Metric stored-name change
        let now = at("2026-12-18T10:05:00Z");
        let t1 = at("2026-12-18T10:00:00Z").timestamp_millis();
        let held_cpu = Held {
            readings: Readings::from([(
                "aws/ec2/cpuutilization".into(),
                reading_at(10.0, t1, Some("m1".into())),
            )]),
            readings_at: Some(at("2026-12-18T10:00:00Z")),
            severity: None,
        };
        assert_eq!(
            write_reason(
                "aws",
                "AWS::EC2::Instance",
                &held_cpu,
                &Readings::from([
                    (
                        "aws/ec2/cpuutilization".into(),
                        reading_at(10.0, t1, Some("m1".into()))
                    ),
                    (
                        "aws/ec2/statuscheckfailed".into(),
                        reading_at(0.0, t1, None)
                    ),
                ]),
                None,
                None,
                now
            ),
            Some(WriteReason::Readings)
        );
        assert_eq!(
            write_reason(
                "aws",
                "AWS::EC2::Instance",
                &held_cpu,
                &Readings::from([(
                    "aws/ec2/cpuutilization".into(),
                    reading_at(10.0, t1, Some("m2".into()))
                )]),
                None,
                None,
                now
            ),
            Some(WriteReason::Metric)
        );

        // 4. from_streamed & merge_collected_readings (older vs newer + disjoint)
        let mut s_map = HashMap::new();
        let mut s_reads = BTreeMap::new();
        s_reads.insert(
            "aws/ec2/cpuutilization".into(),
            ou_telemetry::cloud_stream_readings::StreamedReadingValue {
                value: 88.0,
                time: "2026-12-18T10:02:00.000Z".into(),
            },
        );
        s_map.insert(
            "res-1".into(),
            StreamedCollectedReadings {
                provider: "aws".into(),
                resource_type: "AWS::EC2::Instance".into(),
                readings: s_reads,
            },
        );
        let from_s = from_streamed(s_map.clone());
        let mut older = HashMap::new();
        older.insert(
            "res-1".into(),
            Collected {
                provider: "aws".into(),
                resource_type: "AWS::EC2::Instance".into(),
                readings: Readings::from([(
                    "aws/ec2/cpuutilization".into(),
                    reading_at(20.0, t1, None),
                )]),
            },
        );
        let merged = merge_collected_readings(&older, &from_s);
        assert_eq!(
            merged
                .get("res-1")
                .and_then(|c| c.readings.get("aws/ec2/cpuutilization"))
                .map(|r| r.value),
            Some(88.0)
        );
        let merged2 = merge_collected_readings(&HashMap::new(), &from_s);
        assert!(merged2.contains_key("res-1"));

        // 5. Closed pool write() logs error and returns default
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let err_res = write(&closed, Uuid::new_v4(), Uuid::new_v4(), &from_s, now).await;
        assert_eq!(err_res.written, 0);

        // 6. Real PG write_collected_with_streamed & write_from_payloads
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let cid = Uuid::new_v4();
        let rid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'ReadProj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("rp-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'AWS', 'aws', '{}'::jsonb, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(cid)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResource" (
                   "_id", "projectId", "cloudConnectionId", "name", "slug", "resourceIdentifier",
                   "cloudProvider", "cloudResourceType", "cloudResourceKind", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'i-1', $4, 'res-1', 'aws', 'AWS::EC2::Instance', 'resource', NOW(), NOW(), 1)"#,
        )
        .bind(rid)
        .bind(pid)
        .bind(cid)
        .bind(format!("cr-{}", rid.simple()))
        .execute(&pool)
        .await?;
        let wr = write_collected_with_streamed(&pool, pid, cid, HashMap::new(), s_map, now).await;
        assert_eq!(wr.written, 1);
        let wr2 = write_from_payloads(&pool, pid, cid, &[sqs_payload], now).await;
        assert_eq!(wr2.written, 0);

        // RDS resource has property_paths = ["AllocatedStorage"] -> covers lines 537-548!
        let rds_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudResource" (
                   "_id", "projectId", "cloudConnectionId", "name", "slug", "resourceIdentifier",
                   "cloudProvider", "cloudResourceType", "cloudResourceKind", "cloudProperties",
                   "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, $3, 'db-1', $4, 'rds-res-1', 'aws', 'AWS::RDS::DBInstance', 'resource',
                   '{"AllocatedStorage": 100}'::jsonb, NOW(), NOW(), 1
               )"#,
        )
        .bind(rds_id)
        .bind(pid)
        .bind(cid)
        .bind(format!("rds-{}", rds_id.simple()))
        .execute(&pool)
        .await?;
        let mut rds_map = HashMap::new();
        rds_map.insert(
            "rds-res-1".to_string(),
            Collected {
                provider: "aws".into(),
                resource_type: "AWS::RDS::DBInstance".into(),
                readings: Readings::from([(
                    "aws/rds/cpuutilization".to_string(),
                    reading_at(40.0, now.timestamp_millis(), None),
                )]),
            },
        );
        let wr_rds = write(&pool, pid, cid, &rds_map, now).await;
        assert_eq!(wr_rds.written, 1);
        Ok(())
    }
}
