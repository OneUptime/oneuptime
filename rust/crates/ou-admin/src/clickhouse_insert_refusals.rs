//! The inserts ClickHouse refused, as OneUptime Health says them (#14998, the
//! `clickhouse-health` row of table 2; the Node release's
//! `clickhouse-inserts-refused` and `TelemetryInsertRefusals`, #12765).
//!
//! The ClickHouse client tells each insert ClickHouse refuses for a reason
//! no retry gets past (`ou_db_ch::insert_refusals`). Each process keeps the
//! last refusal of each table in one hash of the server's cache
//! ([`INSERT_REFUSALS_KEY`], Node's), for every process's OneUptime Health to
//! read: the table, its code and when. OneUptime Health says the refusals of the last
//! [`INSERT_REFUSAL_WINDOW`], one finding a reason, to fix: a full disk
//! first, as it turns tables read-only, and a Keeper out of reach does too.
//! A process whose insert into a table it marked goes through again clears
//! the table at once.
//!
//! The Node release lost the rows of a refused insert, and says so. This one
//! keeps most: they have a field of their own in the hash, with the time
//! since when they wait, and a finding that says that they are kept.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheStructures};
use ou_config::setup::InstallKind;
use ou_db_ch::insert_refusals::{InsertRefusalSink, INSERT_REFUSAL_CODES};
use serde::{Deserialize, Serialize};

use crate::clickhouse_retention::table_title;
use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The finding's `InstallationHealthFindingId`.
pub const CLICKHOUSE_INSERTS_REFUSED: &str = "clickhouse-inserts-refused";

/// Where the processes keep the refusals (`TELEMETRY_INSERT_REFUSALS_KEY`).
pub const INSERT_REFUSALS_KEY: &str = "oneuptime:telemetry:clickhouse-insert-refusals";

/// How long a refusal is said after the last one (`INSERT_REFUSAL_WINDOW_MS`).
pub const INSERT_REFUSAL_WINDOW: Duration = Duration::from_secs(10 * 60);

/// A read waits this long for the cache at most (`READ_TIMEOUT_MS`).
pub const READ_TIMEOUT: Duration = Duration::from_secs(1);

/// What the field of a table's kept rows ends with, after the table's name.
/// The name alone is the field of its lost ones, as in the Node release,
/// which reads no other.
const OF_KEPT_ROWS: &str = ":kept";

/// An insert ClickHouse last refused into a table, and when
/// (`ClickhouseInsertRefusal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertRefusal {
    /// The table as the writer names it.
    pub table: String,
    /// Its code: one of [`INSERT_REFUSAL_CODES`].
    pub code: &'static str,
    /// When.
    pub at: DateTime<Utc>,
    /// Since when rows of the table wait to be written again. `None` for
    /// rows that are not saved.
    pub kept_since: Option<DateTime<Utc>>,
}

/// The refusals of one kind: the tables, by their titles, and the latest
/// (`ClickhouseInsertRefusalGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertRefusalGroup {
    pub code: &'static str,
    /// Its name in ClickHouse: `NOT_ENOUGH_SPACE`.
    pub name: &'static str,
    pub tables: Vec<String>,
    pub last_at: DateTime<Utc>,
    /// Since when the first of the rows wait, or `None` when they are lost.
    pub kept_since: Option<DateTime<Utc>>,
}

/// One refusal as the hash has it.
#[derive(Debug, Serialize, Deserialize)]
struct Stored {
    code: String,
    at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<String>,
}

/// Each process's refusals, kept in the server's cache (`TelemetryInsertRefusals.record`
/// and `.clear`): fire and forget, never making an insert wait.
pub struct KeptInsertRefusals {
    cache: Arc<dyn CacheBackend>,
    key: String,
}

impl std::fmt::Debug for KeptInsertRefusals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeptInsertRefusals")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl KeptInsertRefusals {
    /// The refusals kept in `cache` under `key`.
    pub fn new(cache: impl CacheBackend + 'static, key: &str) -> Self {
        Self {
            cache: Arc::new(cache),
            key: key.to_string(),
        }
    }
}

impl InsertRefusalSink for KeptInsertRefusals {
    fn refused(
        &self,
        table: &str,
        code: &'static str,
        at: DateTime<Utc>,
        kept_since: Option<DateTime<Utc>>,
    ) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let text = |time: DateTime<Utc>| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let Ok(value) = serde_json::to_string(&Stored {
            code: code.to_string(),
            at: text(at),
            since: kept_since.map(text),
        }) else {
            return;
        };
        let of_kept_rows = if kept_since.is_some() {
            OF_KEPT_ROWS
        } else {
            ""
        };
        let field = format!("{table}{of_kept_rows}");
        let (cache, key) = (Arc::clone(&self.cache), self.key.clone());
        runtime.spawn(async move {
            if let Err(err) = cache
                .hash_set_with_expiry(&key, &field, &value, INSERT_REFUSAL_WINDOW)
                .await
            {
                tracing::debug!(error = %err, field, "Could not mark ClickHouse refusing inserts into a table.");
            }
        });
    }

    fn cleared(&self, table: &str) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (cache, key) = (Arc::clone(&self.cache), self.key.clone());
        let fields = [table.to_string(), format!("{table}{OF_KEPT_ROWS}")];
        runtime.spawn(async move {
            if let Err(err) = cache.hash_delete(&key, &fields).await {
                tracing::debug!(error = %err, ?fields, "Could not clear ClickHouse's refusals of inserts into a table.");
            }
        });
    }
}

/// Tells this process's refused inserts to `cache`, under Node's key.
pub fn install(cache: impl CacheBackend + 'static) {
    install_with_key(cache, INSERT_REFUSALS_KEY);
}

/// [`install`], under `key`: a test's own.
pub fn install_with_key(cache: impl CacheBackend + 'static, key: &str) {
    ou_db_ch::insert_refusals::install(Arc::new(KeptInsertRefusals::new(cache, key)));
}

/// One stored refusal, or `None` when it is not one: a known code, a table's
/// name and a time (`parseClickhouseInsertRefusal`).
fn parse(field: &str, raw: &str) -> Option<InsertRefusal> {
    let stored: Stored = serde_json::from_str(raw).ok()?;
    let code = INSERT_REFUSAL_CODES
        .iter()
        .find(|(code, _)| *code == stored.code)
        .map(|(code, _)| *code)?;
    let of_kept_rows = field.strip_suffix(OF_KEPT_ROWS);
    let table = of_kept_rows.unwrap_or(field);
    let is_name = !table.is_empty()
        && table.len() <= 200
        && table
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'));
    if !is_name {
        return None;
    }
    let time = |text: &str| {
        let time = DateTime::parse_from_rfc3339(text).ok()?;
        Some(time.with_timezone(&Utc))
    };
    let kept_since = match of_kept_rows {
        Some(_) => Some(time(stored.since.as_deref()?)?),
        None => None,
    };
    Some(InsertRefusal {
        table: table.to_string(),
        code,
        at: time(&stored.at)?,
        kept_since,
    })
}

/// The refusals of the last [`INSERT_REFUSAL_WINDOW`], newest first, read
/// within [`READ_TIMEOUT`] (`TelemetryInsertRefusals.read`). An entry that is
/// not one is left out.
pub async fn read_insert_refusals(
    cache: &dyn CacheBackend,
    key: &str,
    now: DateTime<Utc>,
) -> Result<Vec<InsertRefusal>, String> {
    let entries = tokio::time::timeout(READ_TIMEOUT, cache.hash_entries(key))
        .await
        .map_err(|_| "Valkey did not answer in time".to_string())?
        .map_err(|err| {
            tracing::debug!(error = %err, "Could not read ClickHouse's refused inserts.");
            err.to_string()
        })?;
    let window_ms = i64::try_from(INSERT_REFUSAL_WINDOW.as_millis()).unwrap_or(i64::MAX);
    let mut refusals: Vec<InsertRefusal> = entries
        .iter()
        .filter_map(|(table, raw)| parse(table, raw))
        .filter(|refusal| (now - refusal.at).num_milliseconds() <= window_ms)
        .collect();
    refusals.sort_by_key(|refusal| std::cmp::Reverse(refusal.at));
    Ok(refusals)
}

/// The refusals by kind, a full disk first, each with its tables' titles,
/// by name, and its latest time (`groupClickhouseInsertRefusals`): those
/// whose rows are lost before those whose rows are kept.
pub fn group_refusals(refusals: &[InsertRefusal]) -> Vec<InsertRefusalGroup> {
    INSERT_REFUSAL_CODES
        .iter()
        .flat_map(|(code, name)| [(*code, *name, false), (*code, *name, true)])
        .filter_map(|(code, name, is_kept)| {
            let of_kind: Vec<&InsertRefusal> = refusals
                .iter()
                .filter(|refusal| refusal.code == code && refusal.kept_since.is_some() == is_kept)
                .collect();
            let last_at = of_kind.iter().map(|refusal| refusal.at).max()?;
            let tables: BTreeSet<String> = of_kind
                .iter()
                .map(|refusal| table_title(&refusal.table))
                .collect();
            Some(InsertRefusalGroup {
                code,
                name,
                tables: tables.into_iter().collect(),
                last_at,
                kept_since: of_kind
                    .iter()
                    .filter_map(|refusal| refusal.kept_since)
                    .min(),
            })
        })
        .collect()
}

/// A refused insert's fix: the fix of what causes it - a full disk's, by
/// how the server was installed; a read-only table's; Keeper's - or, for a
/// password ClickHouse no longer takes, what to set
/// (`clickhouseInsertRefusalFix`).
fn refusal_fix(code: &str, install_kind: InstallKind) -> String {
    let catalogue = catalogue();
    let base = |id: &str| {
        catalogue
            .finding(id)
            .map(|entry| entry.fix.clone())
            .unwrap_or_default()
    };
    match code {
        "243" => catalogue.clickhouse_disk_fix_of(install_kind),
        "242" => base("clickhouse-replicas-read-only"),
        "999" | "225" => base("clickhouse-keeper-unreachable"),
        "516" => catalogue.install_words("clickhouseAuthenticationFix", install_kind),
        _ => base(CLICKHOUSE_INSERTS_REFUSED),
    }
}

/// The findings of the refused inserts, a finding a reason, to fix: each
/// one's id is the finding's and the refusal's code
/// (`clickhouse-inserts-refused-242`). Rows that are kept have one of their
/// own (`clickhouse-inserts-refused-242-kept`), which says since when.
pub fn insert_refusal_findings(
    refusals: &[InsertRefusal],
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    group_refusals(refusals)
        .into_iter()
        .map(|group| {
            let mut found = finding(
                CLICKHOUSE_INSERTS_REFUSED,
                InstallationHealthLevel::Fix,
                install_kind,
            )
            .fix(&refusal_fix(group.code, install_kind))
            .value("tables", group.tables.join(", "))
            .value("error", group.name)
            .time("time", group.last_at)
            .admin_path(catalogue.admin_path("clickhouse"));
            let mut id = format!("{CLICKHOUSE_INSERTS_REFUSED}-{}", group.code);
            if let Some(since) = group.kept_since {
                found = found
                    .words(catalogue.sentence("clickhouseInsertsKept"))
                    .time("since", since);
                id.push_str("-kept");
            }
            let mut found = found.build();
            found.id = id;
            found
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(table: &str, code: &'static str, at: &str) -> InsertRefusal {
        InsertRefusal {
            table: table.to_string(),
            code,
            at: DateTime::parse_from_rfc3339(at)
                .map(|at| at.with_timezone(&Utc))
                .unwrap_or_default(),
            kept_since: None,
        }
    }

    #[test]
    fn rows_that_are_kept_are_said_to_be_and_since_when() {
        let refused_at = |at: &str, since: &str| {
            format!(
                r#"{{"code":"243","at":"2026-12-18T{at}:00.000Z","since":"2026-12-18T{since}:00.000Z"}}"#
            )
        };
        // Monitor logs of which some are kept and others lost, metrics that all are kept, and an
        // entry that does not say since when.
        let stored = [
            ("MonitorLogV4:kept", refused_at("10:05", "09:58")),
            ("MetricItemV3:kept", refused_at("10:04", "10:01")),
            (
                "MonitorLogV4",
                r#"{"code":"243","at":"2026-12-18T10:03:00.000Z"}"#.to_string(),
            ),
            (
                "SpanItemV3:kept",
                r#"{"code":"243","at":"2026-12-18T10:03:00.000Z"}"#.to_string(),
            ),
        ];
        let refusals: Vec<InsertRefusal> = stored
            .iter()
            .filter_map(|(field, raw)| parse(field, raw))
            .collect();
        let found = insert_refusal_findings(&refusals, InstallKind::Kubernetes);
        let said: Vec<(&str, &str)> = found
            .iter()
            .map(|finding| (finding.id.as_str(), finding.sentence.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                (
                    "clickhouse-inserts-refused-243",
                    "ClickHouse refused inserts into Monitor Log: NOT_ENOUGH_SPACE, most recently at 2026-12-18 10:03 UTC. That telemetry was not saved.",
                ),
                (
                    "clickhouse-inserts-refused-243-kept",
                    "ClickHouse refused inserts into Metric, Monitor Log: NOT_ENOUGH_SPACE, most recently at 2026-12-18 10:05 UTC. OneUptime has kept that telemetry since 2026-12-18 09:58 UTC, and saves it once ClickHouse takes it.",
                ),
            ]
        );
        assert_eq!(found[0].level, found[1].level);
        assert_eq!(found[0].fix_sentence, found[1].fix_sentence);
    }

    #[test]
    fn refusals_are_grouped_by_reason_a_full_disk_first() {
        let groups = group_refusals(&[
            refusal("SpanItemV3Local", "242", "2026-12-18T10:05:00Z"),
            refusal("LogItemV3Local", "243", "2026-12-18T10:00:00Z"),
            refusal("SpanItemV3Local", "243", "2026-12-18T10:02:00Z"),
        ]);
        let said: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|group| {
                (
                    group.name,
                    group.tables.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            said,
            vec![
                ("NOT_ENOUGH_SPACE", vec!["Log", "Span"]),
                ("TABLE_IS_READ_ONLY", vec!["Span"]),
            ]
        );
        assert_eq!(
            groups[0].last_at,
            refusal("x", "243", "2026-12-18T10:02:00Z").at
        );
    }

    #[test]
    fn each_reason_has_the_fix_of_what_causes_it() {
        let found = insert_refusal_findings(
            &[
                refusal("LogItemV3Local", "243", "2026-12-18T10:00:00Z"),
                refusal("LogItemV3Local", "516", "2026-12-18T10:00:00Z"),
            ],
            InstallKind::DockerCompose,
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "clickhouse-inserts-refused-243");
        assert_eq!(found[1].id, "clickhouse-inserts-refused-516");
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[0].guide_path.as_deref(),
            Some(catalogue().guide("clickhouseRefusesTelemetry"))
        );
        assert!(found[0].sentence.starts_with(
            "ClickHouse refused inserts into Log: NOT_ENOUGH_SPACE, most recently at "
        ));
        assert!(found[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.starts_with("Run npm run cleanup on the server first")));
        assert_eq!(
            found[1].fix_sentence.as_deref(),
            Some("ClickHouse no longer takes OneUptime's user name and password. Set CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env to the ones ClickHouse has, and run npm start.")
        );
        // What is not a refusal is left out.
        assert_eq!(
            parse(
                "LogItemV3Local",
                r#"{"code":"27","at":"2026-12-18T10:00:00Z"}"#
            ),
            None
        );
        assert_eq!(
            parse("bad table", r#"{"code":"243","at":"2026-12-18T10:00:00Z"}"#),
            None
        );
        assert!(parse(
            "LogItemV3Local",
            r#"{"code":"243","at":"2026-12-18T10:00:00.000Z"}"#
        )
        .is_some());

        // Missing table (60) and missing database (81) are reported to OneUptime Health (#21749).
        let missing = insert_refusal_findings(
            &[
                InsertRefusal {
                    kept_since: Some(refusal("x", "60", "2026-12-18T09:55:00Z").at),
                    ..refusal("LogItemV3", "60", "2026-12-18T10:00:00Z")
                },
                refusal("SpanItemV3", "81", "2026-12-18T10:01:00Z"),
            ],
            InstallKind::Kubernetes,
        );
        assert_eq!(missing.len(), 2);
        assert_eq!(missing[0].id, "clickhouse-inserts-refused-60-kept");
        assert!(missing[0].sentence.contains("UNKNOWN_TABLE"));
        assert!(missing[0].sentence.contains("Log"));
        assert_eq!(missing[1].id, "clickhouse-inserts-refused-81");
        assert!(missing[1].sentence.contains("UNKNOWN_DATABASE"));
        assert!(missing[1].sentence.contains("Span"));
    }
}
