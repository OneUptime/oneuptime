//! Unit tests for Power BI scanning, read state (including big-tenant degradation), activity/usage
//! ledgers, refresh histories, failed-refresh state transitions, `Retry-After` parsing, and
//! `read_power_bi` end-to-end (ported from Node's `PowerBiScan.test.ts`, `PowerBiScanner.test.ts`,
//! `PowerBiReadState.test.ts`, `PowerBiBigTenantState.test.ts`,
//! `PowerBiUsageAndRefreshes.test.ts`, and `PowerBiRefreshAlerts.test.ts`).

use crate::data_observability::bi::connectors::{read_power_bi, BiReadInput};
use crate::data_observability::bi::power_bi_activity::{
    encode_continuation_token, get_power_bi_activity_path, get_power_bi_continuation_path,
    read_power_bi_activity_page, read_power_bi_usage, read_power_bi_view, tally_power_bi_views,
    PowerBiGetter, PowerBiUsageCursor, PowerBiView, PowerBiViewActivity,
};
use crate::data_observability::bi::power_bi_dataflows::{
    read_power_bi_dataflow_export, PowerBiDataflowDefinition,
};
use crate::data_observability::bi::power_bi_read_state::{
    get_aged_power_bi_workspaces, get_power_bi_pick_ups, get_power_bi_shown_needs,
    get_power_bi_workspaces_to_scan, is_power_bi_workspace_incomplete, merge_power_bi_workspaces,
    plan_power_bi_scan, read_power_bi_read_state, trim_power_bi_workspace,
    write_power_bi_read_state, PowerBiReadState, PowerBiScanMerge, PowerBiScanPlan,
    WorkspacesToScanInput, MAX_POWER_BI_READ_STATE_LENGTH, POWER_BI_READ_STATE_VERSION,
};
use crate::data_observability::bi::power_bi_refreshes::{
    combine_refresh_histories, read_power_bi_refresh, read_power_bi_refresh_error,
    read_power_bi_refreshable, read_power_bi_refreshes, summarize_power_bi_refreshes,
    PowerBiRefreshTarget,
};
use crate::data_observability::bi::power_bi_scan::{
    compose_power_bi_scan, get_power_bi_dataset_facts, get_power_bi_tables, get_power_bi_upstream,
    read_power_bi_datasource, read_power_bi_scan, read_safe_location, PowerBiDataflowRead,
    PowerBiDatasetRead, PowerBiItem, PowerBiWorkspaceRead, PowerBiWorkspaceTrim,
};
use crate::data_observability::bi::power_bi_scanner::{
    ask_power_bi, chunk_workspaces, describe_running_scans, describe_unscanned_workspaces,
    list_power_bi_workspaces, run_power_bi_scans, settle_power_bi_scans, PowerBiPendingScan,
    PowerBiScanChunk, PowerBiScanError, PowerBiScanOutcome, PowerBiScanTiming, PowerBiScannerApi,
    PowerBiUnscanned, MAX_SIMULTANEOUS_SCANS, POWER_BI_SCAN_QUERY,
    POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS,
};
use crate::data_observability::bi::power_query::PowerQueryDataflowEntity;
use crate::data_observability::bi::request_error::{
    parse_retry_after_ms, BiRequestError, BiToolReadError,
};
use crate::data_observability::bi::tables::{bi_table_name, BiTableRef};
use crate::data_observability::bi::usage::{
    empty_bi_usage_ledger, merge_bi_usage, read_bi_usage_ledger, summarize_bi_usage, BiUsageLedger,
    BiUsageRange, BiUsageRead, BiUsageViewerEntry, BiViewTally, MAX_LEDGER_VIEWERS,
};
use crate::data_observability::bi_lineage::BiSource;
use crate::data_observability::bi_refresh::{
    get_latest_finished_refresh, get_next_failed_refreshes, DataBiDatasetRead, DataBiFailedRefresh,
    DataBiRefreshStatus, DataDashboardRefresh, DataDashboardRefreshHistory,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_security_connectors::testing::{answer, path_of, FakeApi};
use ou_security_connectors::{HttpRequest, HttpResponse};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_default()
}

fn iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn ago(now: DateTime<Utc>, ms: i64) -> String {
    iso(now - Duration::milliseconds(ms))
}

const HOUR_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;
const SHOWN: usize = 2_000;

/// Instant virtual clock for scanner tests: advances the clock immediately on `wait`, recording
/// every wait requested.
struct FakeTiming {
    now_ms: AtomicI64,
    waits: Mutex<Vec<u64>>,
}

impl FakeTiming {
    fn new(start: &str) -> Self {
        Self {
            now_ms: AtomicI64::new(at(start).timestamp_millis()),
            waits: Mutex::new(Vec::new()),
        }
    }

    fn waits(&self) -> Vec<u64> {
        self.waits.lock().clone()
    }
}

#[async_trait]
impl PowerBiScanTiming for FakeTiming {
    async fn wait(&self, ms: u64) {
        self.waits.lock().push(ms);
        self.now_ms.fetch_add(ms as i64, Ordering::SeqCst);
        tokio::task::yield_now().await;
    }

    fn clock_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

// ============================================================================
// 1. Retry-After parsing
// ============================================================================

#[test]
fn retry_after_parses_delay_seconds_http_dates_and_clamps_bounds() {
    let now = at("2026-11-19T10:00:00Z").timestamp_millis();
    assert_eq!(parse_retry_after_ms("0", now), Some(1_000));
    assert_eq!(parse_retry_after_ms(" 45 ", now), Some(45_000));
    assert_eq!(parse_retry_after_ms("99999", now), Some(3_600_000));
    assert_eq!(parse_retry_after_ms("-5", now), None);
    assert_eq!(parse_retry_after_ms("1.5", now), None);
    assert_eq!(parse_retry_after_ms("", now), None);

    // IMF-fixdate, RFC 850, and asctime formats
    assert_eq!(
        parse_retry_after_ms("Thu, 19 Nov 2026 10:02:00 GMT", now),
        Some(120_000)
    );
    assert_eq!(
        parse_retry_after_ms("Thursday, 19-Nov-26 10:02:00 GMT", now),
        Some(120_000)
    );
    assert_eq!(
        parse_retry_after_ms("Thu Nov 19 10:02:00 2026", now),
        Some(120_000)
    );
    // Past date clamps to 1s; far future clamps to 1h; non-ASCII returns None safely.
    assert_eq!(
        parse_retry_after_ms("Thu, 19 Nov 2026 09:00:00 GMT", now),
        Some(1_000)
    );
    assert_eq!(
        parse_retry_after_ms("Thu, 19 Nov 2026 15:00:00 GMT", now),
        Some(3_600_000)
    );
    assert_eq!(parse_retry_after_ms("🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉", now), None);
}

// ============================================================================
// 2. Refresh state transitions (DataBiRefreshAlert)
// ============================================================================

fn mk_refresh(
    status: DataBiRefreshStatus,
    started: &str,
    ended: Option<&str>,
    error: Option<&str>,
) -> DataDashboardRefresh {
    DataDashboardRefresh {
        status,
        started_at: Some(started.to_string()),
        ended_at: ended.map(str::to_string),
        refresh_type: Some("Scheduled".to_string()),
        error: error.map(str::to_string),
    }
}

fn last_only(last: DataDashboardRefresh) -> DataDashboardRefreshHistory {
    DataDashboardRefreshHistory {
        last: Some(last.clone()),
        refresh_count: None,
        failure_count: None,
        refreshes: vec![last],
    }
}

#[test]
fn latest_finished_refresh_skips_unfinished_and_picks_latest_by_end_time() {
    let failed = mk_refresh(
        DataBiRefreshStatus::Failed,
        "2026-11-10T10:00:00.000Z",
        Some("2026-11-10T10:04:00.000Z"),
        Some("GatewayOffline"),
    );
    let history = DataDashboardRefreshHistory {
        last: Some(mk_refresh(
            DataBiRefreshStatus::InProgress,
            "2026-11-10T11:00:00.000Z",
            None,
            None,
        )),
        refresh_count: Some(4),
        failure_count: Some(1),
        refreshes: vec![
            mk_refresh(
                DataBiRefreshStatus::InProgress,
                "2026-11-10T11:00:00.000Z",
                None,
                None,
            ),
            mk_refresh(
                DataBiRefreshStatus::Unknown,
                "2026-11-10T10:30:00.000Z",
                Some("2026-11-10T10:31:00.000Z"),
                None,
            ),
            failed.clone(),
            mk_refresh(
                DataBiRefreshStatus::Completed,
                "2026-11-10T09:00:00.000Z",
                Some("2026-11-10T09:05:00.000Z"),
                None,
            ),
        ],
    };
    assert_eq!(
        get_latest_finished_refresh(Some(&history)),
        Some(failed.clone())
    );

    let completed_later = mk_refresh(
        DataBiRefreshStatus::Completed,
        "2026-11-10T09:50:00.000Z",
        Some("2026-11-10T10:30:00.000Z"),
        None,
    );
    let overlap = DataDashboardRefreshHistory {
        last: Some(failed.clone()),
        refresh_count: None,
        failure_count: None,
        refreshes: vec![failed, completed_later.clone()],
    };
    assert_eq!(
        get_latest_finished_refresh(Some(&overlap)),
        Some(completed_later)
    );
    assert_eq!(get_latest_finished_refresh(None), None);
}

#[test]
fn next_failed_refreshes_tracks_failures_keeps_unread_and_recovers_for_one_hour() {
    let now = at("2026-11-10T11:00:00Z");
    let failed = mk_refresh(
        DataBiRefreshStatus::Failed,
        "2026-11-10T10:00:00.000Z",
        Some("2026-11-10T10:04:00.000Z"),
        Some("GatewayOffline"),
    );
    let cancelled = mk_refresh(
        DataBiRefreshStatus::Cancelled,
        "2026-11-10T10:10:00.000Z",
        Some("2026-11-10T10:12:00.000Z"),
        None,
    );
    let completed = mk_refresh(
        DataBiRefreshStatus::Completed,
        "2026-11-10T11:10:00.000Z",
        Some("2026-11-10T11:15:00.000Z"),
        None,
    );

    let first = get_next_failed_refreshes(
        &[],
        &[
            DataBiDatasetRead {
                dataset_id: "ds1".to_string(),
                name: "Sales".to_string(),
                workspace: Some("Finance".to_string()),
                refresh: Some(Some(last_only(failed.clone()))),
            },
            DataBiDatasetRead {
                dataset_id: "ds2".to_string(),
                name: "Stock".to_string(),
                workspace: Some("Finance".to_string()),
                refresh: Some(Some(last_only(cancelled))),
            },
            DataBiDatasetRead {
                dataset_id: "ds3".to_string(),
                name: "Orders".to_string(),
                workspace: Some("Finance".to_string()),
                refresh: Some(Some(last_only(completed.clone()))),
            },
        ],
        now,
    );
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].dataset_id, "ds1");
    assert_eq!(first[0].status, DataBiRefreshStatus::Failed);
    assert_eq!(first[0].recovered_at, None);
    assert_eq!(first[1].dataset_id, "ds2");
    assert_eq!(first[1].status, DataBiRefreshStatus::Cancelled);

    // Unread (None) and InProgress preserve failing entries with latest name; Some(None) clears.
    let kept = get_next_failed_refreshes(
        &first,
        &[
            DataBiDatasetRead {
                dataset_id: "DS1".to_string(),
                name: "Sales (renamed)".to_string(),
                workspace: Some("Finance".to_string()),
                refresh: Some(Some(last_only(mk_refresh(
                    DataBiRefreshStatus::InProgress,
                    "2026-11-10T11:30:00.000Z",
                    None,
                    None,
                )))),
            },
            DataBiDatasetRead {
                dataset_id: "ds2".to_string(),
                name: "Stock".to_string(),
                workspace: Some("Finance".to_string()),
                refresh: None,
            },
        ],
        at("2026-11-10T11:35:00Z"),
    );
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0].dataset_name, "Sales (renamed)");
    assert_eq!(kept[0].recovered_at, None);
    assert_eq!(kept[1], first[1]);

    // Recovery keeps recovered_at for < 1 hour, preserves original recovered_at, then drops at 1h.
    let recovered = get_next_failed_refreshes(
        &kept,
        &[
            DataBiDatasetRead {
                dataset_id: "ds1".to_string(),
                name: "Sales".to_string(),
                workspace: Some("Finance".to_string()),
                refresh: Some(Some(last_only(completed.clone()))),
            },
            DataBiDatasetRead {
                dataset_id: "ds2".to_string(),
                name: "Stock".to_string(),
                workspace: Some("Finance".to_string()),
                refresh: Some(None),
            },
        ],
        at("2026-11-10T12:00:00Z"),
    );
    assert_eq!(
        recovered,
        vec![DataBiFailedRefresh {
            dataset_name: "Sales".to_string(),
            recovered_at: Some("2026-11-10T12:00:00.000Z".to_string()),
            ..first[0].clone()
        }]
    );

    let still_recovered = get_next_failed_refreshes(
        &recovered,
        &[DataBiDatasetRead {
            dataset_id: "ds1".to_string(),
            name: "Sales".to_string(),
            workspace: Some("Finance".to_string()),
            refresh: Some(Some(last_only(completed.clone()))),
        }],
        at("2026-11-10T12:59:00Z"),
    );
    assert_eq!(still_recovered, recovered);

    let expired = get_next_failed_refreshes(
        &recovered,
        &[DataBiDatasetRead {
            dataset_id: "ds1".to_string(),
            name: "Sales".to_string(),
            workspace: Some("Finance".to_string()),
            refresh: Some(Some(last_only(completed))),
        }],
        at("2026-11-10T13:00:00Z"),
    );
    assert!(expired.is_empty());
}

// ============================================================================
// 3. Usage ledger (BiUsage) & Activity log (PowerBiActivity)
// ============================================================================

#[test]
fn usage_ledger_merges_without_double_counting_prunes_old_days_and_caps_viewers() {
    let now = at("2026-11-10T10:30:00Z");
    let end = "2026-11-10T09:00:00.000Z";
    let read = BiUsageRead {
        previous: BiUsageRange {
            from: "2026-11-01T00:00:00.000Z".to_string(),
            until: "2026-11-10T07:00:00.000Z".to_string(),
        },
        range: BiUsageRange {
            from: "2026-10-31T22:00:00.000Z".to_string(),
            until: end.to_string(),
        },
        tallies: Vec::new(),
    };
    let tallies = vec![
        BiViewTally {
            external_id: "R1".to_string(),
            viewer: "ana".to_string(),
            hour: "2026-11-10T07:00:00.000Z".to_string(),
            views: 3,
            last_viewed_at: "2026-11-10T07:10:00.000Z".to_string(),
        },
        BiViewTally {
            external_id: "R1".to_string(),
            viewer: "kim".to_string(),
            hour: "2026-11-10T08:00:00.000Z".to_string(),
            views: 1,
            last_viewed_at: "2026-11-10T08:10:00.000Z".to_string(),
        },
        BiViewTally {
            external_id: "R1".to_string(),
            viewer: "ana".to_string(),
            hour: "2026-10-31T22:00:00.000Z".to_string(),
            views: 2,
            last_viewed_at: "2026-10-31T22:10:00.000Z".to_string(),
        },
    ];
    let kept = BiUsageLedger {
        from: Some(read.previous.from.clone()),
        until: Some(read.previous.until.clone()),
        last_viewed_at: Some("2026-11-09T12:00:00.000Z".to_string()),
        days: BTreeMap::from([("2026-10-01".to_string(), 7), ("2026-11-09".to_string(), 4)]),
        viewers: BTreeMap::from([
            (
                "gone".to_string(),
                BiUsageViewerEntry {
                    last_viewed_at: "2026-10-01T10:00:00.000Z".to_string(),
                    days: BTreeMap::from([("2026-10-01".to_string(), 7)]),
                },
            ),
            (
                "ana".to_string(),
                BiUsageViewerEntry {
                    last_viewed_at: "2026-11-09T12:00:00.000Z".to_string(),
                    days: BTreeMap::from([("2026-11-09".to_string(), 4)]),
                },
            ),
        ]),
    };

    let once = merge_bi_usage(&kept, &read, &tallies, now);
    assert_eq!(once.from.as_deref(), Some("2026-10-31T22:00:00.000Z"));
    assert_eq!(once.until.as_deref(), Some(end));
    assert_eq!(
        once.days,
        BTreeMap::from([
            ("2026-10-31".to_string(), 2),
            ("2026-11-09".to_string(), 4),
            ("2026-11-10".to_string(), 4),
        ])
    );
    assert!(!once.viewers.contains_key("gone"));
    assert_eq!(
        once.last_viewed_at.as_deref(),
        Some("2026-11-10T08:10:00.000Z")
    );

    // Replaying the same read does not double-count.
    assert_eq!(merge_bi_usage(&once, &read, &tallies, now), once);

    // Summary ranks top viewers and sets `since` while not all 28 days are read.
    let summary = summarize_bi_usage(&once, now);
    assert_eq!(summary.view_count, 10);
    assert_eq!(summary.viewer_count, 2);
    assert_eq!(
        summary.summary.since.as_deref(),
        Some("2026-10-31T22:00:00.000Z")
    );
    assert_eq!(summary.summary.top_viewers[0].viewer, "ana");
    assert_eq!(summary.summary.top_viewers[0].views, 9);

    // Viewer cap keeps the latest MAX_LEDGER_VIEWERS while total daily views keep every view.
    let many_tallies: Vec<BiViewTally> = (0..=MAX_LEDGER_VIEWERS)
        .map(|i| BiViewTally {
            external_id: "R1".to_string(),
            viewer: format!("viewer-{i}@acme.com"),
            hour: "2026-11-10T08:00:00.000Z".to_string(),
            views: 1,
            last_viewed_at: iso(at("2026-11-10T08:00:00Z") + Duration::seconds(i as i64)),
        })
        .collect();
    let capped = merge_bi_usage(&empty_bi_usage_ledger(), &read, &many_tallies, now);
    assert_eq!(capped.viewers.len(), MAX_LEDGER_VIEWERS);
    assert!(!capped.viewers.contains_key("viewer-0@acme.com"));
    assert_eq!(
        capped.days.get("2026-11-10"),
        Some(&((MAX_LEDGER_VIEWERS + 1) as u64))
    );

    // Strict ledger deserialization ignores corrupt entries.
    let strict = read_bi_usage_ledger(Some(&json!({
        "from": "2026-11-01T00:00:00.000Z",
        "until": "not a time",
        "days": { "2026-11-01": 3, "yesterday": 2, "2026-11-02": -1 },
        "viewers": {
            "ana": { "lastViewedAt": "2026-11-01T10:00:00.000Z", "days": { "2026-11-01": 3 } },
            "kim": { "lastViewedAt": "never", "days": {} }
        }
    })));
    assert_eq!(strict.from, None);
    assert_eq!(strict.until, None);
    assert_eq!(strict.days, BTreeMap::from([("2026-11-01".to_string(), 3)]));
    assert_eq!(strict.viewers.len(), 1);
}

struct FakeGetter {
    routes: HashMap<String, Result<Value, BiRequestError>>,
    paths: Mutex<Vec<String>>,
    default_body: Value,
}

impl FakeGetter {
    fn new(routes: Vec<(String, Result<Value, BiRequestError>)>, default_body: Value) -> Self {
        Self {
            routes: routes.into_iter().collect(),
            paths: Mutex::new(Vec::new()),
            default_body,
        }
    }

    fn paths(&self) -> Vec<String> {
        self.paths.lock().clone()
    }
}

#[async_trait]
impl PowerBiGetter for FakeGetter {
    async fn get(&self, path: &str) -> Result<Value, BiRequestError> {
        self.paths.lock().push(path.to_string());
        match self.routes.get(path) {
            Some(Ok(v)) => Ok(v.clone()),
            Some(Err(e)) => Err(e.clone()),
            None => Ok(self.default_body.clone()),
        }
    }
}

#[tokio::test]
async fn activity_log_reads_pages_tokens_views_and_respects_budget_and_errors() {
    let items: HashMap<String, String> = HashMap::from([
        ("r1".to_string(), "R1".to_string()),
        ("app-r1".to_string(), "APP-R1".to_string()),
        ("d1".to_string(), "D1".to_string()),
    ]);

    // Page parsing
    let page = read_power_bi_activity_page(&json!({
        "activityEventEntities": [{ "Id": "1" }, "junk", {}],
        "continuationToken": "abc",
        "lastResultSet": false,
    }));
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.continuation_token.as_deref(), Some("abc"));
    assert_eq!(
        read_power_bi_activity_page(&json!({
            "activityEventEntities": [],
            "continuationToken": "abc",
            "lastResultSet": true,
        }))
        .continuation_token,
        None
    );

    // View extraction: AppReportId preferred when listed, UserKey fallback, ignores IsSuccess:false
    let event_at = "2026-11-10T08:15:00.000Z";
    let obj = |v: Value| v.as_object().cloned().unwrap_or_default();
    assert_eq!(
        read_power_bi_view(
            &obj(json!({
                "Activity": "ViewReport", "CreationTime": event_at,
                "UserId": "Ana@Acme.com", "ReportId": "R1", "AppReportId": "APP-R1"
            })),
            &items
        )
        .map(|v| (v.external_id, v.viewer)),
        Some(("APP-R1".to_string(), "ana@acme.com".to_string()))
    );
    assert_eq!(
        read_power_bi_view(
            &obj(json!({
                "Activity": "ViewDashboard", "CreationTime": event_at,
                "UserKey": "1003BFFD", "ArtifactId": "D1"
            })),
            &items
        )
        .map(|v| (v.external_id, v.viewer)),
        Some(("D1".to_string(), "1003bffd".to_string()))
    );
    assert_eq!(
        read_power_bi_view(
            &obj(json!({
                "Activity": "ViewReport", "CreationTime": event_at,
                "UserId": "ana", "ReportId": "R1", "IsSuccess": false
            })),
            &items
        ),
        None
    );

    // Continuation token encoding is idempotent
    assert_eq!(
        encode_continuation_token("%2BRID%3A244SAKl%3D%3D"),
        "%2BRID%3A244SAKl%3D%3D"
    );
    assert_eq!(
        encode_continuation_token("+RID:244SAKl=="),
        "%2BRID%3A244SAKl%3D%3D"
    );
    assert_eq!(encode_continuation_token("50%off"), "50%25off");

    // Tally grouping
    let tallied = tally_power_bi_views(&[
        PowerBiView {
            external_id: "R1".to_string(),
            viewer: "ana".to_string(),
            at: at("2026-11-10T08:05:00Z"),
        },
        PowerBiView {
            external_id: "R1".to_string(),
            viewer: "ana".to_string(),
            at: at("2026-11-10T08:45:00Z"),
        },
    ]);
    assert_eq!(tallied.len(), 1);
    assert_eq!(tallied[0].views, 2);
    assert_eq!(tallied[0].last_viewed_at, "2026-11-10T08:45:00.000Z");

    // Multi-page read with empty middle page, budget cap (no warning), and 429 warning
    let now = at("2026-11-10T10:30:00Z");
    let h8 = at("2026-11-10T08:00:00Z");
    let getter = FakeGetter::new(
        vec![
            (
                get_power_bi_activity_path(h8, PowerBiViewActivity::ViewReport),
                Ok(json!({
                    "activityEventEntities": [{
                        "Activity": "ViewReport", "CreationTime": "2026-11-10T08:05:00Z",
                        "UserId": "ana@acme.com", "ReportId": "R1"
                    }],
                    "continuationToken": "+tok1",
                    "lastResultSet": false,
                })),
            ),
            (
                get_power_bi_continuation_path("+tok1", PowerBiViewActivity::ViewReport),
                Ok(json!({
                    "activityEventEntities": [],
                    "continuationToken": "%2Btok2",
                    "lastResultSet": false,
                })),
            ),
            (
                get_power_bi_continuation_path("+tok2", PowerBiViewActivity::ViewReport),
                Ok(json!({
                    "activityEventEntities": [{
                        "Activity": "ViewReport", "CreationTime": "2026-11-10T08:25:00Z",
                        "UserId": "ana@acme.com", "ReportId": "R1"
                    }],
                    "lastResultSet": true,
                })),
            ),
        ],
        json!({ "activityEventEntities": [], "lastResultSet": true }),
    );
    let read = read_power_bi_usage(
        &getter,
        &PowerBiUsageCursor::default(),
        now,
        &items,
        Some(4),
    )
    .await;
    assert_eq!(read.warning, None);
    assert_eq!(read.usage.range.from, "2026-11-10T08:00:00.000Z");
    assert_eq!(read.usage.range.until, "2026-11-10T09:00:00.000Z");
    assert_eq!(read.usage.tallies.len(), 1);
    assert_eq!(read.usage.tallies[0].views, 2);

    // 429 yields the exact rate-limit warning
    let limited = FakeGetter::new(
        vec![(
            get_power_bi_activity_path(h8, PowerBiViewActivity::ViewReport),
            Err(BiRequestError::answered(
                "Power BI answered 429: Too many requests",
                429,
                None,
            )),
        )],
        json!({ "activityEventEntities": [], "lastResultSet": true }),
    );
    let limited_read = read_power_bi_usage(
        &limited,
        &PowerBiUsageCursor::default(),
        now,
        &items,
        Some(10),
    )
    .await;
    assert_eq!(
        limited_read.warning.as_deref(),
        Some("Views were not all read: Power BI allows 200 requests of its activity log an hour, and the rest is read next hour.")
    );
}

// ============================================================================
// 4. Refresh histories (PowerBiRefreshes)
// ============================================================================

#[tokio::test]
async fn refreshes_read_capacities_shared_histories_errors_and_combine_across_datasets() {
    let now = at("2026-11-10T10:30:00Z");

    assert_eq!(
        read_power_bi_refresh_error(Some(&json!(
            r#"{"errorCode":"GatewayOffline","errorDescription":"Gateway unreachable"}"#
        )))
        .as_deref(),
        Some("GatewayOffline: Gateway unreachable")
    );
    let attempt_err = read_power_bi_refresh(Some(&json!({
        "status": "Failed",
        "startTime": "2026-11-10T06:00:00Z",
        "endTime": "2026-11-10T06:05:00Z",
        "refreshAttempts": [
            { "serviceExceptionJson": r#"{"errorCode":"First"}"# },
            { "serviceExceptionJson": r#"{"errorCode":"Second"}"# }
        ]
    })));
    assert_eq!(
        attempt_err.as_ref().and_then(|r| r.error.as_deref()),
        Some("Second")
    );

    let summarized = summarize_power_bi_refreshes(
        &[
            json!({ "status": "Completed", "startTime": "2026-11-01T06:00:00Z", "endTime": "2026-11-01T06:05:00Z" }),
            json!({ "status": "Failed", "startTime": "2026-11-10T06:00:00Z", "endTime": "2026-11-10T06:05:00Z" }),
            json!({ "status": "Completed", "startTime": "2026-11-09T06:00:00Z", "endTime": "2026-11-09T06:05:00Z" }),
        ],
        now,
    );
    assert_eq!(summarized.as_ref().and_then(|h| h.refresh_count), Some(2));
    assert_eq!(summarized.as_ref().and_then(|h| h.failure_count), Some(1));
    assert_eq!(
        summarized
            .as_ref()
            .and_then(|h| h.last.as_ref())
            .map(|r| r.status),
        Some(DataBiRefreshStatus::Failed)
    );

    let refreshable = read_power_bi_refreshable(Some(&json!({
        "id": "DS-CAP",
        "refreshCount": 4,
        "refreshFailures": 1,
        "lastRefresh": { "status": "Failed", "endTime": "2026-11-10T06:00:00Z", "serviceExceptionJson": "Oops" }
    })));
    assert_eq!(
        refreshable.as_ref().map(|(id, _)| id.as_str()),
        Some("ds-cap")
    );

    // Combine histories: failed beats completed; among completed, oldest wins.
    let older_ok = last_only(mk_refresh(
        DataBiRefreshStatus::Completed,
        "2026-11-09T01:00:00.000Z",
        Some("2026-11-09T01:05:00.000Z"),
        None,
    ));
    let newer_ok = last_only(mk_refresh(
        DataBiRefreshStatus::Completed,
        "2026-11-10T01:00:00.000Z",
        Some("2026-11-10T01:05:00.000Z"),
        None,
    ));
    let combined_ok =
        combine_refresh_histories(&[Some(Some(newer_ok.clone())), Some(Some(older_ok.clone()))]);
    assert_eq!(
        combined_ok
            .flatten()
            .and_then(|h| h.last)
            .and_then(|r| r.ended_at)
            .as_deref(),
        Some("2026-11-09T01:05:00.000Z")
    );

    // Full read_power_bi_refreshes with capacity + shared + 403 workspace dedupe + 404 skip
    let getter = FakeGetter::new(
        vec![
            (
                "/admin/capacities/refreshables?$top=1000&$skip=0".to_string(),
                Ok(json!({
                    "value": [{
                        "id": "ds-listed",
                        "lastRefresh": { "status": "Completed", "endTime": "2026-11-10T01:00:00Z" }
                    }]
                })),
            ),
            (
                "/groups/w-open/datasets/ds-a/refreshes?$top=60".to_string(),
                Ok(json!({
                    "value": [{
                        "status": "Failed",
                        "startTime": "2026-11-10T06:00:00Z",
                        "endTime": "2026-11-10T06:05:00Z",
                        "serviceExceptionJson": r#"{"errorCode":"ModelRefreshFailed_CredentialsNotSpecified"}"#
                    }]
                })),
            ),
            (
                "/groups/w-open/datasets/ds-gone/refreshes?$top=60".to_string(),
                Err(BiRequestError::answered(
                    "Power BI answered 404: Not found",
                    404,
                    None,
                )),
            ),
            (
                "/groups/w-closed/datasets/ds-b/refreshes?$top=60".to_string(),
                Err(BiRequestError::answered(
                    "Power BI answered 403: Forbidden",
                    403,
                    None,
                )),
            ),
        ],
        json!({ "value": [] }),
    );
    let read = read_power_bi_refreshes(
        &getter,
        &[
            PowerBiRefreshTarget {
                dataset_id: "ds-cap-never".to_string(),
                workspace_id: "w-cap".to_string(),
                on_capacity: true,
            },
            PowerBiRefreshTarget {
                dataset_id: "ds-a".to_string(),
                workspace_id: "w-open".to_string(),
                on_capacity: false,
            },
            PowerBiRefreshTarget {
                dataset_id: "ds-gone".to_string(),
                workspace_id: "w-open".to_string(),
                on_capacity: false,
            },
            PowerBiRefreshTarget {
                dataset_id: "ds-b".to_string(),
                workspace_id: "w-closed".to_string(),
                on_capacity: false,
            },
            PowerBiRefreshTarget {
                dataset_id: "ds-c".to_string(),
                workspace_id: "w-closed".to_string(),
                on_capacity: false,
            },
            PowerBiRefreshTarget {
                dataset_id: "ds-listed".to_string(),
                workspace_id: "w-other".to_string(),
                on_capacity: false,
            },
        ],
        now,
    )
    .await;

    // ds-c was never asked because w-closed already returned 403 on ds-b
    assert_eq!(
        getter.paths(),
        vec![
            "/admin/capacities/refreshables?$top=1000&$skip=0",
            "/groups/w-open/datasets/ds-a/refreshes?$top=60",
            "/groups/w-open/datasets/ds-gone/refreshes?$top=60",
            "/groups/w-closed/datasets/ds-b/refreshes?$top=60",
        ]
    );
    assert_eq!(read.refreshes.get("ds-cap-never"), Some(&None));
    assert!(read
        .refreshes
        .get("ds-a")
        .and_then(|o| o.as_ref())
        .is_some());
    assert!(read
        .refreshes
        .get("ds-listed")
        .and_then(|o| o.as_ref())
        .is_some());
    assert!(!read.refreshes.contains_key("ds-gone"));
    assert!(!read.refreshes.contains_key("ds-b"));
    assert!(!read.refreshes.contains_key("ds-c"));
    assert_eq!(
        read.warnings,
        vec![
            "Refreshes of 2 datasets on shared capacity were not read: Power BI shows a dataset's refreshes only to its workspace's Contributors, Members and Admins. Add the service principal to its workspace to read them."
        ]
    );
}

// ============================================================================
// 5. Scan parsing & composition (PowerBiScan)
// ============================================================================

#[test]
fn power_bi_scan_reads_datasources_shared_queries_composites_and_dataflows() -> TestResult {
    // Safe location strips userinfo, query strings, fragments, and trailing slashes
    assert_eq!(
        read_safe_location(Some(&json!(
            "https://user:pass@contoso.sharepoint.com/sites/fin/?token=secret#frag"
        )))
        .as_deref(),
        Some("https://contoso.sharepoint.com/sites/fin")
    );
    // Datasources
    assert_eq!(
        read_power_bi_datasource(Some(&json!({
            "datasourceType": "Sql",
            "connectionDetails": { "server": "sql01.corp.acme.com", "database": "Sales" }
        }))),
        Some(BiSource {
            kind: "SQL Server".to_string(),
            engine: Some("sqlserver".to_string()),
            server: Some("sql01.corp.acme.com".to_string()),
            database: Some("Sales".to_string()),
            location: None,
        })
    );
    assert_eq!(
        read_power_bi_datasource(Some(&json!({
            "datasourceType": "Extension",
            "connectionDetails": { "kind": "Snowflake", "path": "acct.snowflakecomputing.com;WH" }
        }))),
        Some(BiSource {
            kind: "Snowflake".to_string(),
            engine: Some("snowflake".to_string()),
            server: Some("acct.snowflakecomputing.com".to_string()),
            database: None,
            location: None,
        })
    );

    let scan_obj = json!({
        "workspaces": [{
            "id": "d507422c-8d6d-4361-ac7a-30074a8cd0a1",
            "name": "Facilities",
            "state": "Active",
            "isOnDedicatedCapacity": false,
            "reports": [
                {
                    "id": "c6d072d1-ed20-4b60-8329-16c4b934203b",
                    "name": "Revenue by Site",
                    "datasetId": "E7E8A355-E77B-4418-A7B8-AE5972FDAA03",
                    "modifiedBy": "john@contoso.com"
                },
                {
                    "id": "a3c0c5f1-1111-4c2a-9d1e-6f7a8b9c0d1e",
                    "name": "Site Composite",
                    "datasetId": "f00dfeed-0000-4000-8000-000000000001"
                },
                {
                    "id": "0b1f6a62-1c22-4b1e-9a77-3f0c8d2b7e10",
                    "name": "Excel Checklist",
                    "datasetId": "6d1b0b4e-9a5e-4a0b-8b7a-2c1c1f0e9d33"
                }
            ],
            "dashboards": [{
                "id": "80814ece-9302-49e3-b6bc-bad2f7a86c1a",
                "displayName": "Facilities Board",
                "tiles": [
                    { "id": "t1", "reportId": "c6d072d1-ed20-4b60-8329-16c4b934203b", "datasetId": "e7e8a355-e77b-4418-a7b8-ae5972fdaa03" },
                    { "id": "t2", "datasetId": "6d1b0b4e-9a5e-4a0b-8b7a-2c1c1f0e9d33" },
                    { "id": "t3", "title": "A note" }
                ]
            }],
            "datasets": [
                {
                    "id": "e7e8a355-e77b-4418-a7b8-ae5972fdaa03",
                    "name": "ExportB",
                    "tables": [{
                        "name": "DW_Revenues",
                        "source": [{ "expression": "let Source = Revenues in Source" }]
                    }],
                    "expressions": [{
                        "name": "Revenues",
                        "expression": r#"let Source = Sql.Database("sqlserver.database.windows.net", "DB"), T = Source{[Schema="DB_SCHEMA",Item="DB_SCHEMA_ITEM"]}[Data] in T"#
                    }],
                    "datasourceUsages": [{ "datasourceInstanceId": "c79ad907-df19-43fe-a0f7-d9f365d67070" }],
                    "misconfiguredDatasourceUsages": [{ "datasourceInstanceId": "80ec28bc-fe81-43ea-be52-a07a95cfbcab" }]
                },
                {
                    "id": "6d1b0b4e-9a5e-4a0b-8b7a-2c1c1f0e9d33",
                    "name": "Excel",
                    "schemaRetrievalError": "Unsupported request. Excel full fidelity datasets are not supported",
                    "datasourceUsages": [{ "datasourceInstanceId": "2b5c0e2e-4f1d-4c33-9a7e-0d1f2e3c4b5a" }]
                },
                {
                    "id": "f00dfeed-0000-4000-8000-000000000001",
                    "name": "Site Composite",
                    "tables": [{
                        "name": "Targets",
                        "source": [{ "expression": r#"let Source = PostgreSQL.Database("pg.acme.com", "plans"), T = Source{[Schema="public",Item="targets"]}[Data] in T"# }]
                    }],
                    "upstreamDatasets": [{
                        "targetDatasetId": "e7e8a355-e77b-4418-a7b8-ae5972fdaa03",
                        "groupId": "d507422c-8d6d-4361-ac7a-30074a8cd0a1"
                    }]
                }
            ],
            "dataflows": []
        }],
        "datasourceInstances": [
            {
                "datasourceType": "Sql",
                "connectionDetails": { "server": "sqlserver.database.windows.net", "database": "DB" },
                "datasourceId": "c79ad907-df19-43fe-a0f7-d9f365d67070"
            },
            {
                "datasourceType": "SharePointList",
                "connectionDetails": { "url": "https://contoso.sharepoint.com/sites/facilities/?token=secret" },
                "datasourceId": "2b5c0e2e-4f1d-4c33-9a7e-0d1f2e3c4b5a"
            }
        ],
        "misconfiguredDatasourceInstances": [{
            "datasourceType": "Sql",
            "connectionDetails": { "server": "sqlserver.database.windows.net", "database": "Archive" },
            "datasourceId": "80ec28bc-fe81-43ea-be52-a07a95cfbcab"
        }]
    })
    .as_object()
    .cloned()
    .ok_or("scan_obj is object")?;

    let scanned = read_power_bi_scan(&[scan_obj], SHOWN, &HashMap::new());
    assert_eq!(scanned.items.len(), 4);

    // Composite inherits upstream ExportB table in addition to its own Targets table
    let composite_item = scanned
        .items
        .iter()
        .find(|i| i.name == "Site Composite")
        .ok_or("missing Site Composite")?;
    let composite_tables: Vec<String> =
        get_power_bi_tables(&scanned.datasets, &composite_item.dataset_ids)
            .iter()
            .map(bi_table_name)
            .collect();
    assert_eq!(
        composite_tables,
        vec!["plans.public.targets", "DB.DB_SCHEMA.DB_SCHEMA_ITEM"]
    );

    // Dashboard collects both tile datasets and their sources (including SharePoint with stripped query)
    let board = scanned
        .items
        .iter()
        .find(|i| i.name == "Facilities Board")
        .ok_or("missing Facilities Board")?;
    let upstream = get_power_bi_upstream(&scanned.datasets, &board.dataset_ids);
    assert_eq!(upstream.datasets.len(), 2);
    assert!(upstream.sources.iter().any(|s| {
        s.kind == "SharePoint"
            && s.location.as_deref() == Some("https://contoso.sharepoint.com/sites/facilities")
    }));

    // Dataset facts count tables, queries, and schema errors
    let all_ds: Vec<_> = scanned.datasets.values().collect();
    let facts = get_power_bi_dataset_facts(&all_ds);
    assert_eq!(facts["count"], 3);
    assert_eq!(facts["withTables"], 2);
    assert_eq!(facts["withQueries"], 2);
    assert_eq!(facts["withSchemaError"], 1);
    Ok(())
}

// ============================================================================
// 6. Scanner concurrency, polling, retries, and pickup (PowerBiScanner)
// ============================================================================

struct ScanSlot {
    workspace_ids: Vec<String>,
    asked: usize,
    is_done: bool,
}

struct FakeScanner {
    scans: Mutex<HashMap<String, ScanSlot>>,
    running: AtomicUsize,
    max_running: AtomicUsize,
    get_info_calls: AtomicUsize,
    calls: Mutex<Vec<String>>,
    listed: Vec<Value>,
    polls_needed: usize,
    fail_first_pickup_with_404: bool,
    fail_get_info_with_429: bool,
}

impl FakeScanner {
    fn new() -> Self {
        Self {
            scans: Mutex::new(HashMap::new()),
            running: AtomicUsize::new(0),
            max_running: AtomicUsize::new(0),
            get_info_calls: AtomicUsize::new(0),
            calls: Mutex::new(Vec::new()),
            listed: Vec::new(),
            polls_needed: 0,
            fail_first_pickup_with_404: false,
            fail_get_info_with_429: false,
        }
    }

    fn with_started(self, started: Vec<(&str, Vec<String>)>) -> Self {
        let count = started.len();
        {
            let mut map = self.scans.lock();
            for (scan_id, workspace_ids) in started {
                map.insert(
                    scan_id.to_string(),
                    ScanSlot {
                        workspace_ids,
                        asked: 0,
                        is_done: false,
                    },
                );
            }
        }
        self.running.store(count, Ordering::SeqCst);
        self.max_running.store(count, Ordering::SeqCst);
        self
    }

    fn record_running(&self, now: usize) {
        let mut prev = self.max_running.load(Ordering::SeqCst);
        while now > prev {
            match self
                .max_running
                .compare_exchange(prev, now, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(actual) => prev = actual,
            }
        }
    }
}

#[async_trait]
impl PowerBiScannerApi for FakeScanner {
    async fn get(&self, path: &str) -> Result<Value, BiRequestError> {
        self.calls.lock().push(format!("GET {path}"));
        if path.starts_with("/admin/workspaces/modified") {
            return Ok(Value::Array(self.listed.clone()));
        }
        let scan_id = path.rsplit('/').next().unwrap_or_default().to_string();
        if self.fail_first_pickup_with_404 && scan_id == "unknown" {
            return Err(BiRequestError::answered(
                "Power BI answered 404: The scan was not found.",
                404,
                None,
            ));
        }
        let mut map = self.scans.lock();
        let Some(slot) = map.get_mut(&scan_id) else {
            return Err(BiRequestError::answered(
                "Power BI answered 404: The scan was not found.",
                404,
                None,
            ));
        };
        if path.starts_with("/admin/workspaces/scanStatus/") {
            slot.asked += 1;
            if slot.asked > self.polls_needed {
                if !slot.is_done {
                    slot.is_done = true;
                    self.running.fetch_sub(1, Ordering::SeqCst);
                }
                return Ok(json!({ "id": scan_id, "status": "Succeeded" }));
            }
            return Ok(json!({ "id": scan_id, "status": "Running" }));
        }
        let workspaces: Vec<Value> = slot
            .workspace_ids
            .iter()
            .map(|id| json!({ "id": id, "name": format!("Workspace {id}"), "state": "Active" }))
            .collect();
        Ok(json!({ "workspaces": workspaces }))
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, BiRequestError> {
        self.calls.lock().push(format!("POST {path}"));
        if self.fail_get_info_with_429 {
            return Err(BiRequestError::answered(
                "Power BI answered 429: Too many requests",
                429,
                Some(45 * 60 * 1000),
            ));
        }
        let n = self.get_info_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let scan_id = format!("scan-{n}");
        let workspace_ids: Vec<String> = body
            .get("workspaces")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        self.scans.lock().insert(
            scan_id.clone(),
            ScanSlot {
                workspace_ids,
                asked: 0,
                is_done: false,
            },
        );
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.record_running(now);
        Ok(json!({ "id": scan_id, "status": "NotStarted" }))
    }
}

#[tokio::test]
async fn scanner_lists_chunks_retries_caps_concurrency_and_picks_up_scans() -> TestResult {
    // Chunking
    let ws_ids: Vec<String> = (0..250).map(|i| format!("ws-{i:04}")).collect();
    assert_eq!(chunk_workspaces(&ws_ids).len(), 3);

    // Listing dedupes & lowercases
    let mut listing = FakeScanner::new();
    listing.listed = vec![
        json!({ "id": "3740504D-1F93-42F9-8E9D-C8BA9B787A3B" }),
        json!({ "id": "19cb346c-9839-4e19-81e6-76364d0b836f" }),
        json!({ "id": "3740504d-1f93-42f9-8e9d-c8ba9b787a3b" }),
        json!({ "notAnId": true }),
    ];
    let timing = FakeTiming::new("2026-11-19T10:00:00Z");
    let listed = list_power_bi_workspaces(&listing, None, &timing).await?;
    assert_eq!(
        listed,
        vec![
            "3740504d-1f93-42f9-8e9d-c8ba9b787a3b",
            "19cb346c-9839-4e19-81e6-76364d0b836f",
        ]
    );

    // ask_power_bi retries short 429 and returns Limit on long Retry-After
    let attempts = AtomicUsize::new(0);
    let retried = ask_power_bi(
        || {
            let n = attempts.fetch_add(1, Ordering::SeqCst);
            async move {
                if n < 2 {
                    Err(BiRequestError::answered("429", 429, Some(5_000)))
                } else {
                    Ok(json!({ "ok": true }))
                }
            }
        },
        &timing,
    )
    .await?;
    assert_eq!(retried, json!({ "ok": true }));
    assert_eq!(timing.waits(), vec![5_000, 5_000]);

    let long_limit: Result<Value, _> = ask_power_bi(
        || async { Err(BiRequestError::answered("429", 429, Some(45 * 60 * 1000))) },
        &timing,
    )
    .await;
    assert!(matches!(long_limit, Err(PowerBiScanError::Limit(_))));

    // Concurrency cap: 10 picked-up + 2000 workspaces (20 new chunks) => 30 scanned, max 16 running
    let earlier: Vec<PowerBiPendingScan> = (0..10)
        .map(|i| PowerBiPendingScan {
            scan_id: format!("earlier-{i}"),
            workspace_ids: vec![format!("old-{i}")],
            started_at: "2026-11-19T09:00:00.000Z".to_string(),
        })
        .collect();
    let mut big = FakeScanner::new().with_started(
        earlier
            .iter()
            .map(|s| (s.scan_id.as_str(), s.workspace_ids.clone()))
            .collect(),
    );
    big.polls_needed = 2;
    let big_ids: Vec<String> = (0..2_000).map(|i| format!("ws-{i:05}")).collect();
    let run = run_power_bi_scans(
        &big,
        &big_ids,
        &earlier,
        &FakeTiming::new("2026-11-19T10:00:00Z"),
        POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS,
    )
    .await;
    assert_eq!(run.scanned.len(), 30);
    assert!(big.max_running.load(Ordering::SeqCst) <= MAX_SIMULTANEOUS_SCANS);

    // 404 on picked-up scan rescans anew in same run; superseded scan doesn't fetch scanResult
    let mut gone = FakeScanner::new();
    gone.fail_first_pickup_with_404 = true;
    let gone_run = run_power_bi_scans(
        &gone,
        &[],
        &[PowerBiPendingScan {
            scan_id: "unknown".to_string(),
            workspace_ids: vec!["a".to_string()],
            started_at: "2026-11-19T09:00:00.000Z".to_string(),
        }],
        &FakeTiming::new("2026-11-19T10:00:00Z"),
        POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS,
    )
    .await;
    let settled_gone = settle_power_bi_scans(&gone_run.outcomes);
    assert!(settled_gone.unscanned.is_empty());
    assert!(settled_gone.running.is_empty());
    assert_eq!(gone_run.scanned.len(), 1);

    let superseded = FakeScanner::new().with_started(vec![("earlier", vec!["a".to_string()])]);
    run_power_bi_scans(
        &superseded,
        &["a".to_string()],
        &[PowerBiPendingScan {
            scan_id: "earlier".to_string(),
            workspace_ids: vec!["a".to_string()],
            started_at: "2026-11-19T09:00:00.000Z".to_string(),
        }],
        &FakeTiming::new("2026-11-19T10:00:00Z"),
        POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS,
    )
    .await;
    let calls = superseded.calls.lock().clone();
    assert!(calls.contains(&"GET /admin/workspaces/scanStatus/earlier".to_string()));
    assert!(!calls.contains(&"GET /admin/workspaces/scanResult/earlier".to_string()));

    // 429 on getInfo still finishes picked-up scans
    let mut limited = FakeScanner::new().with_started(vec![("first", vec!["a".to_string()])]);
    limited.fail_get_info_with_429 = true;
    let limited_run = run_power_bi_scans(
        &limited,
        &["b".to_string()],
        &[PowerBiPendingScan {
            scan_id: "first".to_string(),
            workspace_ids: vec!["a".to_string()],
            started_at: "2026-11-19T08:00:00.000Z".to_string(),
        }],
        &FakeTiming::new("2026-11-19T10:00:00Z"),
        POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS,
    )
    .await;
    assert_eq!(limited_run.scanned.len(), 1);
    assert_eq!(limited_run.scanned[0].workspace_ids, vec!["a"]);
    assert_eq!(limited_run.unscanned.len(), 1);
    assert!(limited_run.unscanned[0].reason.contains("45 minutes"));

    // Settle & describe helpers
    let settled = settle_power_bi_scans(&[
        PowerBiScanOutcome::Running(PowerBiPendingScan {
            scan_id: "old".to_string(),
            workspace_ids: vec!["a".to_string(), "b".to_string()],
            started_at: "2026-11-19T08:00:00.000Z".to_string(),
        }),
        PowerBiScanOutcome::Unscanned(PowerBiUnscanned {
            workspace_ids: vec!["b".to_string(), "c".to_string()],
            reason: "Failed.".to_string(),
        }),
        PowerBiScanOutcome::Scanned(PowerBiScanChunk {
            workspace_ids: vec!["c".to_string()],
            result: Map::new(),
            started_at: "2026-11-19T08:30:00.000Z".to_string(),
        }),
    ]);
    assert_eq!(settled.unscanned.len(), 1);
    assert_eq!(settled.unscanned[0].workspace_ids, vec!["b"]);
    assert_eq!(settled.running.len(), 1);
    assert_eq!(settled.running[0].workspace_ids, vec!["a"]);
    assert!(describe_unscanned_workspaces(&settled.unscanned).is_some());
    assert_eq!(
        describe_running_scans(&settled.running, POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS, true)
            .as_deref(),
        Some("Power BI was still scanning 1 workspace when the read stopped waiting after 20 minutes. The next read reads that scan once Power BI has finished it, rather than scanning again.")
    );
    Ok(())
}

// ============================================================================
// 7. Read state & big-tenant degradation (PowerBiReadState)
// ============================================================================

fn mk_dataset(id: &str) -> PowerBiDatasetRead {
    PowerBiDatasetRead {
        dataset_id: id.to_string(),
        name: format!("Dataset {id}"),
        tables: vec![BiTableRef {
            database: Some("Sales".to_string()),
            schema: Some("dbo".to_string()),
            table: "Orders".to_string(),
            engine: Some("sqlserver".to_string()),
            host: Some("sql01".to_string()),
            is_database_exact: true,
            is_entity_set: false,
        }],
        sources: vec![BiSource {
            kind: "SQL Server".to_string(),
            engine: Some("sqlserver".to_string()),
            server: Some("sql01".to_string()),
            database: Some("Sales".to_string()),
            location: None,
        }],
        has_tables: true,
        has_queries: true,
        schema_error: None,
        upstream_dataset_ids: Vec::new(),
        dataflow_ids: Vec::new(),
        dataflow_entities: Vec::new(),
    }
}

fn mk_workspace(id: &str, reports: usize, scanned_at: Option<String>) -> PowerBiWorkspaceRead {
    PowerBiWorkspaceRead {
        id: id.to_string(),
        name: Some(format!("Workspace {id}")),
        on_capacity: false,
        items: (0..reports)
            .map(|i| PowerBiItem {
                external_id: format!("{id}-r{i}"),
                name: format!("Report {i} in {id}"),
                url: format!("https://app.powerbi.com/groups/{id}/reports/{id}-r{i}"),
                folder: Some(format!("Workspace {id}")),
                owner: Some("john@contoso.com".to_string()),
                changed_at: Some(at("2026-11-18T08:00:00Z")),
                dataset_ids: vec![format!("ds-{id}")],
            })
            .collect(),
        datasets: vec![mk_dataset(&format!("ds-{id}"))],
        dataflows: Vec::new(),
        scanned_at,
        trimmed: None,
    }
}

fn mk_state(now: DateTime<Utc>, workspaces: Vec<PowerBiWorkspaceRead>) -> PowerBiReadState {
    PowerBiReadState {
        version: POWER_BI_READ_STATE_VERSION,
        scanned_from: ago(now, HOUR_MS),
        full_scan_at: ago(now, 5 * HOUR_MS),
        pending_workspace_ids: Vec::new(),
        pending_scans: Vec::new(),
        workspaces,
        has_every_workspace: true,
        dataflows: Vec::new(),
        dataflow_exports: Vec::new(),
    }
}

#[test]
fn read_state_plans_scans_picks_up_merges_and_round_trips() -> TestResult {
    let now = at("2026-11-20T08:00:00Z");
    assert_eq!(
        plan_power_bi_scan(None, now, false),
        PowerBiScanPlan {
            is_full: true,
            is_daily: false,
            modified_since: None,
        }
    );

    let mut day_old = mk_state(
        now,
        vec![
            mk_workspace("a", 1, Some(ago(now, 6 * DAY_MS))),
            mk_workspace("b", 1, Some(ago(now, HOUR_MS))),
            mk_workspace("c", 1, Some(ago(now, 2 * HOUR_MS))),
            mk_workspace("d", 1, Some(ago(now, HOUR_MS))),
        ],
    );
    day_old.full_scan_at = ago(now, DAY_MS);

    let daily = plan_power_bi_scan(Some(&day_old), now, true);
    assert!(daily.is_full && daily.is_daily);
    assert_eq!(daily.modified_since, Some(now - Duration::minutes(90)));
    assert!(!plan_power_bi_scan(Some(&day_old), now, false).is_full);

    // Daily read scans only changed, new, and oldest 1/7th of unchanged (skipping deleted d)
    let to_scan = get_power_bi_workspaces_to_scan(&WorkspacesToScanInput {
        state: Some(&day_old),
        plan: &daily,
        listed_ids: &["a".into(), "b".into(), "c".into(), "e".into()],
        changed_ids: Some(&["b".into()]),
        pick_up: &[],
        expired_workspace_ids: &[],
        now,
    });
    assert_eq!(to_scan, vec!["b", "e", "a"]);

    // Incomplete workspace detection & aging
    let mut incomplete = mk_workspace("inc", 1, Some(ago(now, HOUR_MS)));
    incomplete.datasets[0].has_tables = false;
    assert!(is_power_bi_workspace_incomplete(&incomplete));
    let refs: Vec<&PowerBiWorkspaceRead> = day_old.workspaces.iter().collect();
    assert_eq!(get_aged_power_bi_workspaces(&refs, &day_old, now).len(), 1);

    // Pick-ups split fresh vs expired (>23h)
    let mut with_scans = day_old.clone();
    with_scans.pending_scans = vec![
        PowerBiPendingScan {
            scan_id: "fresh".to_string(),
            workspace_ids: vec!["x".to_string()],
            started_at: ago(now, HOUR_MS),
        },
        PowerBiPendingScan {
            scan_id: "stale".to_string(),
            workspace_ids: vec!["y".to_string()],
            started_at: ago(now, 24 * HOUR_MS),
        },
    ];
    let pick_ups = get_power_bi_pick_ups(Some(&with_scans), now);
    assert_eq!(pick_ups.pick_up.len(), 1);
    assert_eq!(pick_ups.expired_workspace_ids, vec!["y"]);

    // Merge full keeps existing order with new after, drops unlisted, retains failed
    let merged = merge_power_bi_workspaces(
        &[
            mk_workspace("a", 1, None),
            mk_workspace("b", 1, None),
            mk_workspace("c", 1, None),
        ],
        true,
        &["c".into(), "b".into(), "f".into()],
        &[
            PowerBiScanMerge {
                workspace_ids: vec!["c".into(), "f".into()],
                read: Some(vec![mk_workspace("c", 2, None), mk_workspace("f", 1, None)]),
                pending: None,
            },
            PowerBiScanMerge {
                workspace_ids: vec!["b".into()],
                read: None,
                pending: None,
            },
        ],
    );
    let merged_ids: Vec<&str> = merged.workspaces.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(merged_ids, vec!["b", "c", "f"]);
    assert_eq!(merged.pending_workspace_ids, vec!["b"]);

    // Round-trip write -> read preserves entity sets, exact databases, trimmed, etc.
    let mut rt_state = mk_state(now, vec![mk_workspace("a", 1, Some(ago(now, HOUR_MS)))]);
    rt_state.workspaces[0].datasets[0].tables[0].is_entity_set = true;
    let written = write_power_bi_read_state(&rt_state, SHOWN).ok_or("state should fit")?;
    let round_tripped = read_power_bi_read_state(Some(&written)).ok_or("state should read")?;
    assert_eq!(round_tripped, rt_state);
    Ok(())
}

#[test]
fn big_tenant_read_state_degrades_step_by_step_and_always_keeps_pending_scans() -> TestResult {
    let now = at("2026-11-20T08:00:00Z");
    let scans = vec![PowerBiPendingScan {
        scan_id: "e7d03602-4873-4760-b37e-1563ef5358e3".to_string(),
        workspace_ids: vec!["w0".to_string()],
        started_at: ago(now, HOUR_MS),
    }];

    let heavy = |id: &str, tables: usize| {
        let mut ws = mk_workspace(id, 1, Some(ago(now, HOUR_MS)));
        ws.datasets[0].tables = (0..tables)
            .map(|i| BiTableRef {
                database: Some("Sales".to_string()),
                schema: Some("dbo".to_string()),
                table: format!("Orders_{i:06}"),
                engine: Some("sqlserver".to_string()),
                host: Some("sql01".to_string()),
                is_database_exact: false,
                is_entity_set: false,
            })
            .collect();
        ws
    };

    // Step 1: drops oversized dataflow definitions first while keeping all workspaces
    let mut s1 = mk_state(
        now,
        vec![mk_workspace("w0", 1, None), mk_workspace("w1", 1, None)],
    );
    s1.pending_scans = scans.clone();
    s1.dataflows = vec![(
        "df-1".to_string(),
        PowerBiDataflowDefinition {
            modified_at: None,
            read_at: ago(now, HOUR_MS),
            entities: None,
            error: Some("x".repeat(MAX_POWER_BI_READ_STATE_LENGTH)),
            version: 1.0,
        },
    )];
    let w1 = write_power_bi_read_state(&s1, SHOWN).ok_or("step 1 should fit")?;
    let r1 = read_power_bi_read_state(Some(&w1)).ok_or("step 1 should read")?;
    assert!(r1.dataflows.is_empty());
    assert_eq!(r1.workspaces.len(), 2);
    assert!(r1.has_every_workspace);
    assert_eq!(r1.pending_scans, scans);

    // Step 2: trims workspaces past shown items while keeping shown workspaces whole
    let mut s2 = mk_state(
        now,
        (0..10).map(|i| heavy(&format!("w{i}"), 11_000)).collect(),
    );
    s2.pending_scans = scans.clone();
    let w2 = write_power_bi_read_state(&s2, 2).ok_or("step 2 should fit")?;
    assert!(serde_json::to_string(&w2)?.encode_utf16().count() <= MAX_POWER_BI_READ_STATE_LENGTH);
    let r2 = read_power_bi_read_state(Some(&w2)).ok_or("step 2 should read")?;
    assert!(r2.has_every_workspace);
    assert_eq!(r2.workspaces.len(), 10);
    assert!(r2.workspaces[0].trimmed.is_none());
    assert!(r2.workspaces[1].trimmed.is_none());
    assert_eq!(
        r2.workspaces[7].trimmed,
        Some(PowerBiWorkspaceTrim {
            item_count: 1,
            dataset_ids: vec!["ds-w7".to_string()],
        })
    );
    assert_eq!(r2.pending_scans, scans);

    // Step 5/6: when even shown workspaces exceed 8M chars, drops workspaces (hasEveryWorkspace=false)
    // and keeps pendingScans
    let mut s5 = mk_state(
        now,
        (0..10).map(|i| heavy(&format!("w{i}"), 11_000)).collect(),
    );
    s5.pending_scans = scans.clone();
    s5.pending_workspace_ids = vec!["w9".to_string()];
    let w5 = write_power_bi_read_state(&s5, SHOWN).ok_or("step 5 should fit")?;
    let r5 = read_power_bi_read_state(Some(&w5)).ok_or("step 5 should read")?;
    assert!(!r5.has_every_workspace);
    assert!(r5.workspaces.is_empty());
    assert_eq!(r5.pending_workspace_ids, vec!["w9"]);
    assert_eq!(r5.pending_scans, scans);

    // Trimmed workspace needed again is added to pending_workspace_ids; shown needs traverse dataflows
    let mut ws_a = mk_workspace("a", 1, None);
    ws_a.items[0].dataset_ids = vec!["ds-held".to_string()];
    ws_a.datasets[0].dataflow_entities = vec![PowerQueryDataflowEntity {
        workspace_id: None,
        workspace_name: None,
        dataflow_id: None,
        dataflow_name: Some("Sales Flow".to_string()),
        entity: "Orders".to_string(),
    }];
    let holder = trim_power_bi_workspace(&mk_workspace("holder", 0, None), false);
    let mut holder_with_ds = holder;
    holder_with_ds.trimmed = Some(PowerBiWorkspaceTrim {
        item_count: 0,
        dataset_ids: vec!["ds-held".to_string()],
    });
    let mut flow_ws = mk_workspace("flows", 0, None);
    flow_ws.datasets.clear();
    flow_ws.dataflows = vec![PowerBiDataflowRead {
        id: "df-2".to_string(),
        name: "Sales Flow".to_string(),
        modified_at: None,
        sources: Vec::new(),
    }];
    let needs = get_power_bi_shown_needs(&[ws_a.clone(), holder_with_ds.clone(), flow_ws], SHOWN);
    assert!(needs.whole.contains("a"));
    assert!(needs.rescan.contains(&"holder".to_string()));

    let s_rescan = mk_state(now, vec![ws_a, holder_with_ds]);
    let w_rescan = write_power_bi_read_state(&s_rescan, SHOWN).ok_or("rescan state fits")?;
    let r_rescan = read_power_bi_read_state(Some(&w_rescan)).ok_or("rescan state reads")?;
    assert_eq!(r_rescan.pending_workspace_ids, vec!["holder"]);

    // Trimmed workspace holds its place in compose_power_bi_scan
    let composed = compose_power_bi_scan(
        &[
            mk_workspace("a", 2, None),
            trim_power_bi_workspace(&mk_workspace("t", 2, None), false),
            mk_workspace("b", 2, None),
        ],
        4,
        &HashMap::new(),
    );
    let ids: Vec<&str> = composed
        .items
        .iter()
        .map(|i| i.external_id.as_str())
        .collect();
    assert_eq!(ids, vec!["a-r0", "a-r1"]);
    Ok(())
}

// ============================================================================
// 8. End-to-end read_power_bi: BOM dataflow export, views, refreshes, pickup
// ============================================================================

#[tokio::test]
async fn read_power_bi_end_to_end_with_bom_dataflow_and_timeout_pickup() -> TestResult {
    let now = at("2026-11-19T12:30:00Z");
    let creds = json!({
        "tenantId": "tenant-1",
        "clientId": "client-1",
        "clientSecret": "secret-1",
    })
    .as_object()
    .cloned()
    .ok_or("creds object")?;

    // Dataflow export returned with a UTF-8 BOM
    let bom_dataflow = format!(
        "\u{FEFF}{}",
        json!({
            "name": "Orders Flow",
            "pbi:mashup": {
                "document": r#"section Section1; shared Orders = let Source = PostgreSQL.Database("pg.acme.com", "orders"), T = Source{[Schema="public",Item="orders"]}[Data] in T;"#
            }
        })
    );
    assert!(
        read_power_bi_dataflow_export(&serde_json::from_str::<Value>(
            bom_dataflow.trim_start_matches('\u{FEFF}')
        )?)
        .is_some()
    );

    let api = FakeApi::new(move |req: &HttpRequest, _| {
        let p = path_of(req);
        if p == "/tenant-1/oauth2/v2.0/token" {
            return Ok(answer(200, &json!({ "access_token": "tok-123" })));
        }
        if p.starts_with("/v1.0/myorg/admin/workspaces/modified") {
            return Ok(answer(200, &json!([{ "id": "W1" }])));
        }
        if p.starts_with("/v1.0/myorg/admin/workspaces/getInfo") {
            return Ok(answer(
                200,
                &json!({ "id": "scan-1", "status": "NotStarted" }),
            ));
        }
        if p == "/v1.0/myorg/admin/workspaces/scanStatus/scan-1" {
            return Ok(answer(
                200,
                &json!({ "id": "scan-1", "status": "Succeeded" }),
            ));
        }
        if p == "/v1.0/myorg/admin/workspaces/scanResult/scan-1" {
            return Ok(answer(
                200,
                &json!({
                    "workspaces": [{
                        "id": "w1",
                        "name": "Finance",
                        "state": "Active",
                        "isOnDedicatedCapacity": true,
                        "reports": [{
                            "id": "R1", "name": "Revenue", "datasetId": "DS1", "modifiedBy": "kim@acme.com"
                        }],
                        "dashboards": [],
                        "datasets": [{
                            "id": "DS1",
                            "name": "Sales Model",
                            "tables": [{
                                "name": "Orders",
                                "source": [{
                                    "expression": r#"let Source = PowerPlatform.Dataflows(null), W = Source{[Id="Workspaces"]}[Data], WS = W{[workspaceId="w1"]}[Data], DF = WS{[dataflowId="df-1"]}[Data], E = DF{[entity="Orders"]}[Data] in E"#
                                }]
                            }],
                            "upstreamDataflows": [{ "targetDataflowId": "df-1", "groupId": "w1" }]
                        }],
                        "dataflows": [{ "objectId": "df-1", "name": "Orders Flow" }]
                    }]
                }),
            ));
        }
        if p == "/v1.0/myorg/admin/dataflows/df-1/export" {
            return Ok(HttpResponse::new(
                200,
                bom_dataflow.clone(),
                Default::default(),
            ));
        }
        if p.starts_with("/v1.0/myorg/admin/capacities/refreshables") {
            return Ok(answer(
                200,
                &json!({
                    "value": [{
                        "id": "DS1",
                        "refreshCount": 5,
                        "refreshFailures": 1,
                        "lastRefresh": {
                            "status": "Failed",
                            "startTime": "2026-11-19T11:00:00Z",
                            "endTime": "2026-11-19T11:05:00Z",
                            "serviceExceptionJson": r#"{"errorCode":"GatewayOffline"}"#
                        }
                    }]
                }),
            ));
        }
        if p.starts_with("/v1.0/myorg/admin/activityevents") {
            let events =
                if req.url.contains("2026-11-19T10:00:00.000Z") && req.url.contains("ViewReport") {
                    json!([{
                        "Activity": "ViewReport",
                        "CreationTime": "2026-11-19T10:15:00Z",
                        "UserId": "ana@acme.com",
                        "ReportId": "R1"
                    }])
                } else {
                    json!([])
                };
            return Ok(answer(
                200,
                &json!({ "activityEventEntities": events, "lastResultSet": true }),
            ));
        }
        Ok(answer(404, &json!({ "message": format!("unhandled {p}") })))
    });

    let timing = FakeTiming::new("2026-11-19T12:30:00Z");
    let input = BiReadInput {
        base_url: "",
        credentials: &creds,
        transport: api.as_ref(),
        usage_cursor: PowerBiUsageCursor {
            from: Some(at("2026-11-19T10:00:00Z")),
            until: Some(at("2026-11-19T10:00:00Z")),
        },
        read_state: None,
        is_scheduled: true,
        now,
        timing: Some(&timing),
    };
    let read = read_power_bi(&input)
        .await
        .map_err(|e| e.message().to_string())?;
    assert_eq!(read.dashboards.len(), 1);
    assert_eq!(read.dashboards[0].external_id, "R1");
    assert_eq!(
        read.dashboards[0]
            .tables
            .iter()
            .map(bi_table_name)
            .collect::<Vec<_>>(),
        vec!["orders.public.orders"]
    );
    assert_eq!(
        read.dashboards[0]
            .refresh
            .as_ref()
            .and_then(|o| o.as_ref())
            .and_then(|h| h.last.as_ref())
            .map(|r| r.status),
        Some(DataBiRefreshStatus::Failed)
    );
    assert_eq!(read.usage.as_ref().map(|u| u.tallies.len()), Some(1));
    assert_eq!(read.datasets.as_ref().map(Vec::len), Some(1));
    assert!(read.read_state.as_ref().and_then(|o| o.as_ref()).is_some());
    assert!(read.warnings.is_empty());

    // First-read timeout returns BiToolReadError::KeptState preserving pendingScans
    let slow_api = FakeApi::new(|req: &HttpRequest, _| {
        let p = path_of(req);
        if p == "/tenant-1/oauth2/v2.0/token" {
            return Ok(answer(200, &json!({ "access_token": "tok-123" })));
        }
        if p.starts_with("/v1.0/myorg/admin/workspaces/modified") {
            return Ok(answer(200, &json!([{ "id": "w1" }])));
        }
        if p.starts_with("/v1.0/myorg/admin/workspaces/getInfo") {
            return Ok(answer(
                200,
                &json!({ "id": "scan-slow", "status": "NotStarted" }),
            ));
        }
        if p == "/v1.0/myorg/admin/workspaces/scanStatus/scan-slow" {
            return Ok(answer(
                200,
                &json!({ "id": "scan-slow", "status": "Running" }),
            ));
        }
        Ok(answer(404, &json!({ "message": format!("unhandled {p}") })))
    });
    let slow_timing = FakeTiming::new("2026-11-19T12:30:00Z");
    let slow_input = BiReadInput {
        base_url: "",
        credentials: &creds,
        transport: slow_api.as_ref(),
        usage_cursor: PowerBiUsageCursor::default(),
        read_state: None,
        is_scheduled: false,
        now,
        timing: Some(&slow_timing),
    };
    let timed_out = read_power_bi(&slow_input).await;
    match timed_out {
        Err(BiToolReadError::KeptState {
            message,
            read_state: Some(kept_json),
        }) => {
            assert!(message.contains("Power BI was still scanning 1 workspace"));
            let parsed = read_power_bi_read_state(Some(&kept_json)).ok_or("kept state parses")?;
            assert_eq!(parsed.pending_scans.len(), 1);
            assert_eq!(parsed.pending_scans[0].scan_id, "scan-slow");
        }
        other => return Err(format!("expected KeptState error, got {other:?}").into()),
    }

    // Verify query constant matches Power BI API spec
    assert!(POWER_BI_SCAN_QUERY.contains("datasetExpressions=True"));
    Ok(())
}
