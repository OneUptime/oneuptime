//! What a connection's stream delivered, and when, as `CloudConnection.streamSummary` keeps it
//! (Node's `Types/CloudConnection/CloudStream.ts` summary and `CloudStreamActivity`): the
//! sources each delivery came from - an account and a region, with the namespaces of its metrics
//! and the log groups of its logs, a week at most - when a delivery last came, when an Azure
//! connection's event hubs were last read, and the last delivery refused and why.
//!
//! Shared by the ingest, which notes each delivery a stream pushes, and the worker's read of an
//! Azure connection's event hubs (#14928), which notes each read.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

/// How long a source is kept since it last delivered.
pub const CLOUD_STREAM_SOURCE_RETENTION_DAYS: i64 = 7;
/// The most sources of each kind kept.
pub const CLOUD_STREAM_MAX_SOURCES: usize = 200;
/// The most namespaces kept per metric source.
pub const CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE: usize = 150;
/// The most log groups kept per log source.
pub const CLOUD_STREAM_MAX_LOG_GROUPS_PER_SOURCE: usize = 100;
/// The longest name kept.
pub const CLOUD_STREAM_MAX_NAME_LENGTH: usize = 512;

const READ_STREAM_SUMMARY_SQL: &str = r#"SELECT "streamSummary" FROM "CloudConnection" WHERE _id = $1::uuid AND "deletedAt" IS NULL LIMIT 1"#;
const WRITE_STREAM_SUMMARY_SQL: &str = r#"UPDATE "CloudConnection" SET "streamSummary" = $1 WHERE _id = $2::uuid AND "deletedAt" IS NULL"#;

/// Where metrics came from: an account and a region, with their namespaces (`CloudStreamMetricSource`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStreamMetricSource {
    pub account_id: String,
    pub region: String,
    #[serde(default)]
    pub namespaces: Vec<String>,
    pub last_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub every_metric: Option<bool>,
}

/// Where logs came from: an account and a region, with their log groups (`CloudStreamLogSource`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStreamLogSource {
    pub account_id: String,
    pub region: String,
    #[serde(default)]
    pub log_groups: Vec<String>,
    pub last_at: String,
}

/// The last delivery refused, and why (`lastRefusal`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStreamRefusalNote {
    pub at: String,
    pub reason: String,
}

/// `CloudConnection.streamSummary` (`CloudStreamSummary`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStreamSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_delivery_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_read_at: Option<String>,
    #[serde(default)]
    pub metric_sources: Vec<CloudStreamMetricSource>,
    #[serde(default)]
    pub log_sources: Vec<CloudStreamLogSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_refusal: Option<CloudStreamRefusalNote>,
}

/// A name as kept: trimmed, at most [`CLOUD_STREAM_MAX_NAME_LENGTH`] characters.
pub fn clamp_stream_name(raw: &str) -> String {
    raw.trim()
        .chars()
        .take(CLOUD_STREAM_MAX_NAME_LENGTH)
        .collect()
}

/// The later of two ISO times; one that cannot be read loses to one that can.
pub fn newest_iso(a: Option<&str>, b: Option<&str>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => {
            let tx = DateTime::parse_from_rfc3339(x).ok();
            let ty = DateTime::parse_from_rfc3339(y).ok();
            match (tx, ty) {
                (Some(dx), Some(dy)) => {
                    if dx >= dy {
                        Some(x.to_string())
                    } else {
                        Some(y.to_string())
                    }
                }
                (Some(_), None) => Some(x.to_string()),
                (None, Some(_)) => Some(y.to_string()),
                (None, None) => Some(y.to_string()),
            }
        }
        (Some(x), None) => Some(x.to_string()),
        (None, Some(y)) => Some(y.to_string()),
        (None, None) => None,
    }
}

/// `preferred` then `existing`, each name once, at most `limit`.
pub fn merge_unique_names(preferred: &[String], existing: &[String], limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in preferred.iter().chain(existing.iter()) {
        let cleaned = clamp_stream_name(item);
        if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
            out.push(cleaned);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

/// `seen` merged into `stored` (`mergeCloudStreamSummary`): sources a week old or more are
/// dropped, the newest of each time kept.
pub fn merge_stream_summary(
    stored: &CloudStreamSummary,
    seen: &CloudStreamSummary,
    now: DateTime<Utc>,
) -> CloudStreamSummary {
    let cutoff = now - ChronoDuration::days(CLOUD_STREAM_SOURCE_RETENTION_DAYS);
    let is_fresh = |iso: &str| {
        DateTime::parse_from_rfc3339(iso)
            .map(|dt| dt.with_timezone(&Utc) >= cutoff)
            .unwrap_or(false)
    };

    let mut metric_map: HashMap<(String, String), CloudStreamMetricSource> = HashMap::new();
    for src in stored
        .metric_sources
        .iter()
        .chain(seen.metric_sources.iter())
    {
        if src.account_id.is_empty() || !is_fresh(&src.last_at) {
            continue;
        }
        let key = (src.account_id.clone(), src.region.clone());
        match metric_map.get_mut(&key) {
            Some(cur) => {
                let incoming_newer = newest_iso(Some(&cur.last_at), Some(&src.last_at)).as_deref()
                    == Some(src.last_at.as_str());
                if incoming_newer {
                    cur.namespaces = merge_unique_names(
                        &src.namespaces,
                        &cur.namespaces,
                        CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE,
                    );
                    cur.last_at = src.last_at.clone();
                    if src.template_version.is_some() {
                        cur.template_version = src.template_version;
                        cur.every_metric = src.every_metric;
                    }
                } else {
                    cur.namespaces = merge_unique_names(
                        &cur.namespaces,
                        &src.namespaces,
                        CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE,
                    );
                }
            }
            None => {
                metric_map.insert(key, src.clone());
            }
        }
    }
    let mut metric_sources: Vec<CloudStreamMetricSource> = metric_map.into_values().collect();
    metric_sources.sort_by(|a, b| b.last_at.cmp(&a.last_at));
    metric_sources.truncate(CLOUD_STREAM_MAX_SOURCES);

    let mut log_map: HashMap<(String, String), CloudStreamLogSource> = HashMap::new();
    for src in stored.log_sources.iter().chain(seen.log_sources.iter()) {
        if src.account_id.is_empty() || !is_fresh(&src.last_at) {
            continue;
        }
        let key = (src.account_id.clone(), src.region.clone());
        match log_map.get_mut(&key) {
            Some(cur) => {
                let incoming_newer = newest_iso(Some(&cur.last_at), Some(&src.last_at)).as_deref()
                    == Some(src.last_at.as_str());
                if incoming_newer {
                    cur.log_groups = merge_unique_names(
                        &src.log_groups,
                        &cur.log_groups,
                        CLOUD_STREAM_MAX_LOG_GROUPS_PER_SOURCE,
                    );
                    cur.last_at = src.last_at.clone();
                } else {
                    cur.log_groups = merge_unique_names(
                        &cur.log_groups,
                        &src.log_groups,
                        CLOUD_STREAM_MAX_LOG_GROUPS_PER_SOURCE,
                    );
                }
            }
            None => {
                log_map.insert(key, src.clone());
            }
        }
    }
    let mut log_sources: Vec<CloudStreamLogSource> = log_map.into_values().collect();
    log_sources.sort_by(|a, b| b.last_at.cmp(&a.last_at));
    log_sources.truncate(CLOUD_STREAM_MAX_SOURCES);

    let last_refusal = match (&stored.last_refusal, &seen.last_refusal) {
        (Some(a), Some(b)) => {
            if newest_iso(Some(&a.at), Some(&b.at)).as_deref() == Some(b.at.as_str()) {
                Some(b.clone())
            } else {
                Some(a.clone())
            }
        }
        (Some(a), None) => Some(a.clone()),
        (None, Some(b)) => Some(b.clone()),
        (None, None) => None,
    };

    CloudStreamSummary {
        last_delivery_at: newest_iso(
            stored.last_delivery_at.as_deref(),
            seen.last_delivery_at.as_deref(),
        ),
        last_read_at: newest_iso(stored.last_read_at.as_deref(), seen.last_read_at.as_deref()),
        metric_sources,
        log_sources,
        last_refusal,
    }
}

/// The stored summary of `connection_id` with `seen` merged in, written back
/// (`CloudStreamActivity.write`). Nothing is written for a connection that is gone.
pub async fn write_merged(
    pool: &PgPool,
    connection_id: &str,
    seen: &CloudStreamSummary,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let Some(stored) = sqlx::query_scalar::<_, Option<Value>>(READ_STREAM_SUMMARY_SQL)
        .bind(connection_id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(());
    };
    let stored = stored
        .and_then(|value| serde_json::from_value::<CloudStreamSummary>(value).ok())
        .unwrap_or_default();
    let merged = merge_stream_summary(&stored, seen, now);
    let payload = serde_json::to_value(&merged).unwrap_or_else(|_| json!({}));
    sqlx::query(WRITE_STREAM_SUMMARY_SQL)
        .bind(payload)
        .bind(connection_id)
        .execute(pool)
        .await?;
    Ok(())
}
