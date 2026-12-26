//! What a connection's stream delivered, and when, as `CloudConnection.streamSummary` keeps it
//! (Node's `Types/CloudConnection/CloudStream.ts` summary and `CloudStreamActivity`): the
//! sources each delivery came from - an account and a region, with the namespaces of its metrics
//! and the log groups of its logs, a week at most - when a delivery last came, when an Azure
//! connection's event hubs were last read, which of them are behind and which let go of events
//! before they were read, and the last delivery refused and why.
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

/// An event hub of an Azure connection that holds events OneUptime has not read yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStreamBehind {
    pub region: String,
    /// The events that came from then on are still to be read.
    pub since: String,
}

/// Events an event hub of an Azure connection let go of before OneUptime read them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStreamLoss {
    pub region: String,
    /// How many in the last week, or since the first of them when that is less.
    pub events: i64,
    pub last_at: String,
}

/// A time for which an Azure connection's own reads write the metrics of a region, as its event
/// hub is far behind: what was measured from `from` on, until before `until`. The stream leaves
/// it out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStreamOwnReads {
    pub region: String,
    pub from: String,
    /// `None` while the event hub is still behind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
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
    /// Every event hub that is behind; `None` when nothing is said of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub behind: Option<Vec<CloudStreamBehind>>,
    /// What each event hub let go of unread; `None` when nothing is said of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lost: Option<Vec<CloudStreamLoss>>,
    /// When the connection's own reads write metrics in place of the event hubs; `None` when
    /// nothing is said of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_reads: Option<Vec<CloudStreamOwnReads>>,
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

/// `seen` merged into `stored` (`mergeCloudStreamSummary`): sources and losses a week old or more
/// are dropped, the newest of each time kept. What `seen` says of the event hubs that are behind,
/// of what was lost and of the connection's own reads takes the place of what is stored.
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
    let behind = seen.behind.as_ref().or(stored.behind.as_ref()).cloned();
    let mut lost = seen.lost.as_ref().or(stored.lost.as_ref()).cloned();
    if let Some(lost) = &mut lost {
        lost.retain(|loss| is_fresh(&loss.last_at));
    }
    let own_reads = seen.own_reads.as_ref().or(stored.own_reads.as_ref());

    CloudStreamSummary {
        last_delivery_at: newest_iso(
            stored.last_delivery_at.as_deref(),
            seen.last_delivery_at.as_deref(),
        ),
        last_read_at: newest_iso(stored.last_read_at.as_deref(), seen.last_read_at.as_deref()),
        metric_sources,
        log_sources,
        last_refusal,
        behind: behind.filter(|behind| !behind.is_empty()),
        lost: lost.filter(|lost| !lost.is_empty()),
        own_reads: own_reads.filter(|own| !own.is_empty()).cloned(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use uuid::Uuid;

    #[test]
    fn clamp_newest_iso_and_merge_unique_names_cover_all_branches() {
        assert_eq!(clamp_stream_name("  aws/ec2  "), "aws/ec2");
        let long = "a".repeat(CLOUD_STREAM_MAX_NAME_LENGTH + 25);
        assert_eq!(clamp_stream_name(&long).len(), CLOUD_STREAM_MAX_NAME_LENGTH);

        let t1 = "2026-06-01T10:00:00Z";
        let t2 = "2026-06-01T12:00:00Z";
        assert_eq!(newest_iso(Some(t2), Some(t1)).as_deref(), Some(t2));
        assert_eq!(newest_iso(Some(t1), Some(t2)).as_deref(), Some(t2));
        assert_eq!(newest_iso(Some(t1), Some("bad")).as_deref(), Some(t1));
        assert_eq!(newest_iso(Some("bad"), Some(t2)).as_deref(), Some(t2));
        assert_eq!(
            newest_iso(Some("bad-a"), Some("bad-b")).as_deref(),
            Some("bad-b")
        );
        assert_eq!(newest_iso(Some(t1), None).as_deref(), Some(t1));
        assert_eq!(newest_iso(None, Some(t2)).as_deref(), Some(t2));
        assert_eq!(newest_iso(None, None), None);

        let merged = merge_unique_names(
            &["  a ".to_string(), "".to_string(), "b".to_string()],
            &["a".to_string(), "c".to_string(), "d".to_string()],
            3,
        );
        assert_eq!(merged, vec!["a", "b", "c"]);
    }

    #[test]
    fn merge_stream_summary_merges_fresh_sources_drops_stale_and_picks_newest_refusal() {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 10, 12, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        let stale = "2026-06-01T00:00:00Z".to_string();
        let older = "2026-06-09T10:00:00Z".to_string();
        let newer = "2026-06-10T10:00:00Z".to_string();

        let stored = CloudStreamSummary {
            last_delivery_at: Some(older.clone()),
            last_read_at: Some(newer.clone()),
            metric_sources: vec![
                CloudStreamMetricSource {
                    account_id: "".to_string(),
                    region: "us-east-1".to_string(),
                    namespaces: vec!["AWS/EC2".to_string()],
                    last_at: newer.clone(),
                    template_version: None,
                    every_metric: None,
                },
                CloudStreamMetricSource {
                    account_id: "111".to_string(),
                    region: "us-east-1".to_string(),
                    namespaces: vec!["AWS/RDS".to_string()],
                    last_at: stale.clone(),
                    template_version: None,
                    every_metric: None,
                },
                CloudStreamMetricSource {
                    account_id: "222".to_string(),
                    region: "us-east-1".to_string(),
                    namespaces: vec!["AWS/EC2".to_string()],
                    last_at: older.clone(),
                    template_version: Some(1),
                    every_metric: Some(false),
                },
                CloudStreamMetricSource {
                    account_id: "333".to_string(),
                    region: "eu-west-1".to_string(),
                    namespaces: vec!["AWS/S3".to_string()],
                    last_at: newer.clone(),
                    template_version: Some(2),
                    every_metric: Some(true),
                },
            ],
            log_sources: vec![
                CloudStreamLogSource {
                    account_id: "111".to_string(),
                    region: "us-east-1".to_string(),
                    log_groups: vec!["/stale".to_string()],
                    last_at: stale,
                },
                CloudStreamLogSource {
                    account_id: "222".to_string(),
                    region: "us-east-1".to_string(),
                    log_groups: vec!["/app/old".to_string()],
                    last_at: older.clone(),
                },
                CloudStreamLogSource {
                    account_id: "333".to_string(),
                    region: "eu-west-1".to_string(),
                    log_groups: vec!["/app/newest".to_string()],
                    last_at: newer.clone(),
                },
            ],
            last_refusal: Some(CloudStreamRefusalNote {
                at: older.clone(),
                reason: "older refusal".to_string(),
            }),
            ..CloudStreamSummary::default()
        };

        let seen = CloudStreamSummary {
            last_delivery_at: Some(newer.clone()),
            last_read_at: Some(older.clone()),
            metric_sources: vec![
                CloudStreamMetricSource {
                    account_id: "222".to_string(),
                    region: "us-east-1".to_string(),
                    namespaces: vec!["AWS/Lambda".to_string()],
                    last_at: newer.clone(),
                    template_version: Some(3),
                    every_metric: Some(true),
                },
                CloudStreamMetricSource {
                    account_id: "333".to_string(),
                    region: "eu-west-1".to_string(),
                    namespaces: vec!["AWS/ELB".to_string()],
                    last_at: older.clone(),
                    template_version: Some(1),
                    every_metric: Some(false),
                },
            ],
            log_sources: vec![
                CloudStreamLogSource {
                    account_id: "222".to_string(),
                    region: "us-east-1".to_string(),
                    log_groups: vec!["/app/new".to_string()],
                    last_at: newer.clone(),
                },
                CloudStreamLogSource {
                    account_id: "333".to_string(),
                    region: "eu-west-1".to_string(),
                    log_groups: vec!["/app/older".to_string()],
                    last_at: older.clone(),
                },
            ],
            last_refusal: Some(CloudStreamRefusalNote {
                at: newer.clone(),
                reason: "newer refusal".to_string(),
            }),
            ..CloudStreamSummary::default()
        };

        let merged = merge_stream_summary(&stored, &seen, now);
        assert_eq!(merged.last_delivery_at.as_deref(), Some(newer.as_str()));
        assert_eq!(merged.last_read_at.as_deref(), Some(newer.as_str()));
        assert_eq!(merged.metric_sources.len(), 2);
        let m222 = merged.metric_sources.iter().find(|s| s.account_id == "222");
        assert_eq!(
            m222.map(|s| s.namespaces.as_slice()),
            Some(&["AWS/Lambda".to_string(), "AWS/EC2".to_string()][..])
        );
        assert_eq!(m222.and_then(|s| s.template_version), Some(3));
        assert_eq!(m222.and_then(|s| s.every_metric), Some(true));
        let m333 = merged.metric_sources.iter().find(|s| s.account_id == "333");
        assert_eq!(
            m333.map(|s| s.namespaces.as_slice()),
            Some(&["AWS/S3".to_string(), "AWS/ELB".to_string()][..])
        );
        assert_eq!(merged.log_sources.len(), 2);
        assert_eq!(
            merged.last_refusal.as_ref().map(|r| r.reason.as_str()),
            Some("newer refusal")
        );

        // Cover remaining refusal arms: stored newer, stored-only, seen-only, neither.
        let stored_newer = merge_stream_summary(&seen, &stored, now);
        assert_eq!(
            stored_newer
                .last_refusal
                .as_ref()
                .map(|r| r.reason.as_str()),
            Some("newer refusal")
        );
        let empty = CloudStreamSummary::default();
        assert_eq!(
            merge_stream_summary(&stored, &empty, now)
                .last_refusal
                .as_ref()
                .map(|r| r.reason.as_str()),
            Some("older refusal")
        );
        assert_eq!(
            merge_stream_summary(&empty, &seen, now)
                .last_refusal
                .as_ref()
                .map(|r| r.reason.as_str()),
            Some("newer refusal")
        );
        assert!(merge_stream_summary(&empty, &empty, now)
            .last_refusal
            .is_none());
    }

    #[test]
    fn what_is_behind_and_lost_is_said_until_a_read_says_otherwise() {
        let now = Utc::now();
        let said = CloudStreamSummary {
            behind: Some(vec![CloudStreamBehind {
                region: "westeurope".to_string(),
                since: (now - ChronoDuration::hours(3)).to_rfc3339(),
            }]),
            lost: Some(vec![
                CloudStreamLoss {
                    region: "eastus".to_string(),
                    events: 12,
                    last_at: (now - ChronoDuration::hours(5)).to_rfc3339(),
                },
                CloudStreamLoss {
                    region: "westus".to_string(),
                    events: 7,
                    last_at: (now - ChronoDuration::days(8)).to_rfc3339(),
                },
            ]),
            own_reads: Some(vec![CloudStreamOwnReads {
                region: "westeurope".to_string(),
                from: (now - ChronoDuration::hours(2)).to_rfc3339(),
                until: None,
            }]),
            ..CloudStreamSummary::default()
        };
        // A note of something else leaves them; what was lost more than a week ago goes.
        let merged = merge_stream_summary(&said, &CloudStreamSummary::default(), now);
        assert_eq!(merged.behind, said.behind);
        assert_eq!(merged.own_reads, said.own_reads);
        let regions = |summary: &CloudStreamSummary| -> Vec<String> {
            let lost = summary.lost.iter().flatten();
            lost.map(|loss| loss.region.clone()).collect()
        };
        assert_eq!(regions(&merged), vec!["eastus"]);

        // A read that found nothing left says so, and nothing is kept of it.
        let read_to_the_end = CloudStreamSummary {
            behind: Some(Vec::new()),
            own_reads: Some(Vec::new()),
            ..CloudStreamSummary::default()
        };
        let merged = merge_stream_summary(&merged, &read_to_the_end, now);
        assert_eq!(regions(&merged), vec!["eastus"]);
        assert_eq!((merged.behind, merged.own_reads), (None, None));
    }

    #[tokio::test]
    async fn write_merged_persists_summary_on_live_postgres_and_skips_missing_connection(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let now = Utc::now();
        let missing_id = Uuid::new_v4();
        let seen = CloudStreamSummary {
            last_delivery_at: Some(now.to_rfc3339()),
            metric_sources: vec![CloudStreamMetricSource {
                account_id: "123456789012".to_string(),
                region: "us-east-1".to_string(),
                namespaces: vec!["AWS/EC2".to_string()],
                last_at: now.to_rfc3339(),
                template_version: Some(2),
                every_metric: Some(true),
            }],
            ..CloudStreamSummary::default()
        };
        write_merged(&pool, &missing_id.to_string(), &seen, now).await?;

        let project_id = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"INSERT INTO "CloudConnection"
               ("_id", "projectId", "name", "provider", "isEnabled", "secrets", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'aws-prod', 'AWS', TRUE, '{}', 1, NOW(), NOW())"#,
        )
        .bind(conn_id)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        write_merged(&pool, &conn_id.to_string(), &seen, now).await?;

        let stored: Option<Value> = sqlx::query_scalar(READ_STREAM_SUMMARY_SQL)
            .bind(conn_id.to_string())
            .fetch_one(&pool)
            .await?;
        let parsed: CloudStreamSummary = serde_json::from_value(stored.unwrap_or(Value::Null))?;
        assert_eq!(parsed.metric_sources.len(), 1);
        assert_eq!(parsed.metric_sources[0].account_id, "123456789012");
        assert_eq!(parsed.metric_sources[0].namespaces, vec!["AWS/EC2"]);
        Ok(())
    }
}
