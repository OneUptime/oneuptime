//! Project-facing server impact reader (`GET /api/project-server-impact`, `#12798`, `#16382`).
//!
//! Reads open OneUptime Health finding periods (`InstanceHealthFindingPeriod`), live ClickHouse
//! reachability (`ClickHouseClient::ping`, 3s timeout), and live ClickHouse insert backpressure
//! (`oneuptime:telemetry:clickhouse-insert-backpressure` in cache/Valkey), and caches the answer
//! per replica for 5 seconds (`SERVER_IMPACT_READ_AGAIN_SHOWN_MS`).
//!
//! Never exposes datastore names, queue names, or operator diagnostics — only whether telemetry,
//! notifications, or monitor checks are delayed and since when. Always returns all `null` on
//! OneUptime Cloud (`billing_enabled == true`).

use crate::state::CoreDomainState;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_admin::clickhouse_health::INSERT_BACKPRESSURE_KEY;
use ou_admin::health_history::{read_periods, HistoryPeriod};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::time::Duration;

/// Cache TTL matching `SERVER_IMPACT_READ_AGAIN_SHOWN_MS` (5 seconds).
pub(crate) const SERVER_IMPACT_CACHE_TTL_MS: i64 = 5 * 1000;

/// Timeout for live ClickHouse ping (`CLICKHOUSE_PING_TIMEOUT_MS`).
const CLICKHOUSE_PING_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum open/recent `InstanceHealthFindingPeriod` rows read (`PERIODS_READ_LIMIT`).
const PERIODS_READ_LIMIT: i64 = 500;

/// Window after `telemetry-lost` ended during which members are still told
/// (`SERVER_IMPACT_TELEMETRY_LOST_WITHIN_MS`, 10 minutes).
const TELEMETRY_LOST_WITHIN_MS: i64 = 10 * 60 * 1000;

/// Maximum staleness of an open finding period's `lastSeenAt` before it is ignored
/// (`SERVER_IMPACT_SEEN_WITHIN_MS`, 20 minutes).
const FINDING_SEEN_WITHIN_MS: i64 = 20 * 60 * 1000;

const FINDING_CLICKHOUSE: &str = "clickhouse";
const FINDING_CLICKHOUSE_BACKPRESSURE: &str = "clickhouse-insert-backpressure";
const FINDING_CLICKHOUSE_REFUSED: &str = "clickhouse-inserts-refused";
const FINDING_TELEMETRY_LOST: &str = "telemetry-lost";
const FINDING_GLOBAL_PROBE_BEHIND: &str = "global-probe-behind";
const FINDING_QUEUE_BACKLOG_TELEMETRY: &str = "queue-backlog-Telemetry";
const FINDING_QUEUE_BACKLOG_PAGING: &str = "queue-backlog-WorkerCritical";
const FINDING_QUEUE_BACKLOG_NOTIFICATIONS: &str = "queue-backlog-WorkerNotifications";
const FINDING_QUEUE_BACKLOG_MONITOR_INGEST: &str = "queue-backlog-MonitorIngest";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerImpactArea {
    Telemetry,
    Notifications,
    Monitors,
}

/// Answer returned by `GET /api/project-server-impact` (`ProjectServerImpactAnswer`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProjectServerImpactAnswer {
    pub(crate) telemetry_delayed: Option<String>,
    pub(crate) notifications_delayed: Option<String>,
    pub(crate) monitors_checked_late: Option<String>,
}

impl ProjectServerImpactAnswer {
    pub(crate) fn to_json(&self) -> Value {
        let field = |since: &Option<String>| match since {
            Some(ts) => json!({ "since": ts }),
            None => Value::Null,
        };
        json!({
            "telemetryDelayed": field(&self.telemetry_delayed),
            "notificationsDelayed": field(&self.notifications_delayed),
            "monitorsCheckedLate": field(&self.monitors_checked_late),
        })
    }
}

/// Live observations from the App process (`ServerImpactLive`).
///
/// - `None`: live probe could not determine status -> defer to `InstanceHealthFindingPeriod`.
/// - `Some(None)`: live probe confirmed healthy right now -> suppresses stale finding period.
/// - `Some(Some(since))`: live probe confirmed degraded since `since`.
#[derive(Debug, Clone, Copy, Default)]
struct ServerImpactLive {
    clickhouse_down_since: Option<Option<DateTime<Utc>>>,
    insert_backpressure_since: Option<Option<DateTime<Utc>>>,
}

#[derive(Debug, Default)]
struct CachedState {
    cached: Option<(ProjectServerImpactAnswer, i64)>,
    clickhouse_down_since: Option<DateTime<Utc>>,
    insert_backpressure_since: Option<DateTime<Utc>>,
}

/// Per-`CoreDomainState` 5-second cache and live-degradation tracker for
/// `GET /api/project-server-impact`.
#[derive(Debug, Default)]
pub(crate) struct ServerImpactCache {
    inner: Mutex<CachedState>,
}

fn is_of_kind(finding_key: &str, kind: &str) -> bool {
    finding_key == kind
        || finding_key
            .strip_prefix(kind)
            .is_some_and(|rest| rest.starts_with('-'))
}

fn parse_rfc3339(raw: Option<&str>) -> Option<DateTime<Utc>> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn finding_area(
    finding_key: &str,
    finding: &Value,
    now: DateTime<Utc>,
) -> Option<ServerImpactArea> {
    if finding_key == FINDING_CLICKHOUSE
        || finding_key == FINDING_CLICKHOUSE_BACKPRESSURE
        || is_of_kind(finding_key, FINDING_CLICKHOUSE_REFUSED)
        || finding_key == FINDING_QUEUE_BACKLOG_TELEMETRY
    {
        return Some(ServerImpactArea::Telemetry);
    }

    if is_of_kind(finding_key, FINDING_TELEMETRY_LOST) {
        let to_ts = parse_rfc3339(
            finding
                .get("times")
                .and_then(|t| t.get("to"))
                .and_then(Value::as_str),
        )?;
        let elapsed = now.signed_duration_since(to_ts);
        return (elapsed <= ChronoDuration::milliseconds(TELEMETRY_LOST_WITHIN_MS))
            .then_some(ServerImpactArea::Telemetry);
    }

    if finding_key == FINDING_QUEUE_BACKLOG_PAGING
        || finding_key == FINDING_QUEUE_BACKLOG_NOTIFICATIONS
    {
        return Some(ServerImpactArea::Notifications);
    }

    if is_of_kind(finding_key, FINDING_GLOBAL_PROBE_BEHIND)
        || finding_key == FINDING_QUEUE_BACKLOG_MONITOR_INGEST
    {
        return Some(ServerImpactArea::Monitors);
    }

    None
}

/// The answer, from the record's periods and what the App sees now, which
/// wins: a member is told within seconds when `ClickHouse` goes and when it is back.
fn compute_server_impact(
    periods: &[HistoryPeriod],
    live: ServerImpactLive,
    now: DateTime<Utc>,
) -> ProjectServerImpactAnswer {
    let mut earliest_telemetry: Option<DateTime<Utc>> = None;
    let mut earliest_notifications: Option<DateTime<Utc>> = None;
    let mut earliest_monitors: Option<DateTime<Utc>> = None;

    let record_earliest = |slot: &mut Option<DateTime<Utc>>, since: DateTime<Utc>| match *slot {
        Some(existing) if existing <= since => {}
        _ => *slot = Some(since),
    };

    let max_age = ChronoDuration::milliseconds(FINDING_SEEN_WITHIN_MS);

    for period in periods {
        if period.closed_at.is_some() || period.cleared_at.is_some() {
            continue;
        }
        if now.signed_duration_since(period.last_seen_at) > max_age {
            continue;
        }
        // Live healthy observation overrides a stale finding period of the same key.
        if period.finding_key == FINDING_CLICKHOUSE
            && matches!(live.clickhouse_down_since, Some(None))
        {
            continue;
        }
        if period.finding_key == FINDING_CLICKHOUSE_BACKPRESSURE
            && matches!(live.insert_backpressure_since, Some(None))
        {
            continue;
        }
        let Some(area) = finding_area(&period.finding_key, &period.finding, now) else {
            continue;
        };
        match area {
            ServerImpactArea::Telemetry => {
                record_earliest(&mut earliest_telemetry, period.opened_at);
            }
            ServerImpactArea::Notifications => {
                record_earliest(&mut earliest_notifications, period.opened_at);
            }
            ServerImpactArea::Monitors => {
                record_earliest(&mut earliest_monitors, period.opened_at);
            }
        }
    }

    if let Some(Some(since)) = live.clickhouse_down_since {
        record_earliest(&mut earliest_telemetry, since);
    }
    if let Some(Some(since)) = live.insert_backpressure_since {
        record_earliest(&mut earliest_telemetry, since);
    }

    let format_iso = |dt: DateTime<Utc>| dt.to_rfc3339_opts(SecondsFormat::Millis, true);
    ProjectServerImpactAnswer {
        telemetry_delayed: earliest_telemetry.map(format_iso),
        notifications_delayed: earliest_notifications.map(format_iso),
        monitors_checked_late: earliest_monitors.map(format_iso),
    }
}

/// Reads the current server impact for `GET /api/project-server-impact` with 5-second caching.
pub(crate) async fn read_project_server_impact(
    state: &CoreDomainState,
) -> ProjectServerImpactAnswer {
    // Never reported on OneUptime Cloud (billing_enabled == true).
    if state.config.billing_enabled {
        return ProjectServerImpactAnswer::default();
    }

    let now_ms = state.now_ms();
    if let Some((cached, read_at_ms)) = state.server_impact.inner.lock().cached.as_ref() {
        if now_ms.saturating_sub(*read_at_ms) < SERVER_IMPACT_CACHE_TTL_MS {
            return cached.clone();
        }
    }

    let now = DateTime::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);

    let periods_fut = async {
        let Some(pool) = state.store.pg_pool() else {
            return Vec::new();
        };
        match read_periods(pool, now, PERIODS_READ_LIMIT).await {
            Ok(periods) => periods,
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    "Could not read what members are told about the server's trouble."
                );
                Vec::new()
            }
        }
    };

    let ch_fut = async {
        let ch = state.clickhouse.as_deref()?;
        let ok = tokio::time::timeout(CLICKHOUSE_PING_TIMEOUT, ch.ping())
            .await
            .is_ok_and(|res| res.is_ok());
        Some(ok)
    };

    let backpressure_fut = async {
        let cache = state.cache.as_deref()?;
        match cache.get(INSERT_BACKPRESSURE_KEY).await {
            Ok(Some(_)) => Some(true),
            Ok(None) => Some(false),
            Err(_) => None,
        }
    };

    let (periods, ch_answering, backpressure_active) =
        tokio::join!(periods_fut, ch_fut, backpressure_fut);

    let live = {
        let mut guard = state.server_impact.inner.lock();
        let clickhouse_down_since = match ch_answering {
            Some(true) => {
                guard.clickhouse_down_since = None;
                Some(None)
            }
            Some(false) => {
                let since = *guard.clickhouse_down_since.get_or_insert(now);
                Some(Some(since))
            }
            None => None,
        };
        let insert_backpressure_since = match backpressure_active {
            Some(true) => {
                let since = *guard.insert_backpressure_since.get_or_insert(now);
                Some(Some(since))
            }
            Some(false) => {
                guard.insert_backpressure_since = None;
                Some(None)
            }
            None => None,
        };
        ServerImpactLive {
            clickhouse_down_since,
            insert_backpressure_since,
        }
    };

    let answer = compute_server_impact(&periods, live, now);
    state.server_impact.inner.lock().cached = Some((answer.clone(), now_ms));
    answer
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_admin::status_health::InstallationHealthLevel;

    fn sample_period(
        key: &str,
        opened_at: DateTime<Utc>,
        last_seen_at: DateTime<Utc>,
        finding: Value,
    ) -> HistoryPeriod {
        HistoryPeriod {
            finding_key: key.to_string(),
            kind: key.to_string(),
            level: InstallationHealthLevel::Fix,
            last_level: InstallationHealthLevel::Fix,
            opened_at,
            last_seen_at,
            cleared_at: None,
            closed_at: None,
            check_count: 1,
            finding: finding.clone(),
            worst_finding: finding,
            fix_since: None,
        }
    }

    /// What a member notices of a finding, and what of them says nothing to a member.
    #[test]
    fn a_finding_tells_members_of_what_they_notice_alone() {
        use ServerImpactArea::{Monitors, Notifications, Telemetry};
        for (key, area) in [
            ("clickhouse", Some(Telemetry)),
            ("clickhouse-insert-backpressure", Some(Telemetry)),
            // A full disk, a read-only table: ClickHouse refuses the inserts.
            ("clickhouse-inserts-refused", Some(Telemetry)),
            ("clickhouse-inserts-refused-243", Some(Telemetry)),
            ("queue-backlog-Telemetry", Some(Telemetry)),
            ("queue-backlog-WorkerCritical", Some(Notifications)),
            ("queue-backlog-WorkerNotifications", Some(Notifications)),
            ("queue-backlog-MonitorIngest", Some(Monitors)),
            (
                "global-probe-behind-6f1c3a52-0000-4000-8000-000000000001",
                Some(Monitors),
            ),
            // Filling, not full: telemetry is stored until ClickHouse refuses it.
            ("clickhouse-disk", None),
            ("clickhouse-disk-forecast", None),
            ("clickhouse-too-many-parts", None),
            ("clickhouse-schema-drift", None),
            ("queue-backlog-Worker", None),
            ("queue-backlog-AuditLogWrite", None),
            ("global-probe-devices-behind-6f1c3a52", None),
            ("global-probe-release", None),
            ("valkey-memory", None),
            ("postgres", None),
            ("migration-failed", None),
        ] {
            assert_eq!(finding_area(key, &Value::Null, Utc::now()), area, "{key}");
        }
    }

    /// Telemetry lost is told for ten minutes after the loss ended.
    #[test]
    fn telemetry_lost_is_told_for_ten_minutes_after() {
        let now = Utc::now();
        for (ended_seconds_ago, is_told) in [(0, true), (600, true), (601, false)] {
            let ended = now - ChronoDuration::seconds(ended_seconds_ago);
            let finding = json!({ "times": { "to": ended.to_rfc3339() } });
            assert_eq!(
                finding_area("telemetry-lost-storage-refused", &finding, now).is_some(),
                is_told,
                "{ended_seconds_ago}"
            );
        }
        assert_eq!(finding_area("telemetry-lost", &json!({}), now), None);
    }

    /// What the App sees now wins over the record, which says since when
    /// where it saw it first and speaks alone where the App cannot tell.
    #[test]
    fn what_the_app_sees_now_wins_over_the_record() {
        let now = Utc::now();
        let opened = now - ChronoDuration::minutes(25);
        let seen = now - ChronoDuration::minutes(5);
        let just_now = now - ChronoDuration::seconds(30);
        let recorded = |key: &str| vec![sample_period(key, opened, seen, json!({}))];
        let mut cleared = recorded("clickhouse-insert-backpressure");
        cleared[0].cleared_at = Some(seen);
        for (case, periods, clickhouse, backpressure, since) in [
            ("nothing found", vec![], Some(None), Some(None), None),
            (
                "down now",
                vec![],
                Some(Some(just_now)),
                None,
                Some(just_now),
            ),
            (
                "down, as the record says for longer",
                recorded("clickhouse"),
                Some(Some(just_now)),
                None,
                Some(opened),
            ),
            (
                "back, whatever the record still holds",
                recorded("clickhouse"),
                Some(None),
                Some(None),
                None,
            ),
            (
                "the App cannot tell of the backpressure",
                recorded("clickhouse-insert-backpressure"),
                Some(None),
                None,
                Some(opened),
            ),
            ("cleared in the record", cleared, None, None, None),
        ] {
            let live = ServerImpactLive {
                clickhouse_down_since: clickhouse,
                insert_backpressure_since: backpressure,
            };
            let told = ProjectServerImpactAnswer {
                telemetry_delayed: since
                    .map(|since| since.to_rfc3339_opts(SecondsFormat::Millis, true)),
                ..ProjectServerImpactAnswer::default()
            };
            assert_eq!(compute_server_impact(&periods, live, now), told, "{case}");
        }
    }

    #[test]
    fn compute_server_impact_maps_all_areas_honors_live_overrides_and_staleness() {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_else(Utc::now);
        let t_old = now - ChronoDuration::minutes(25);
        let t_opened_1 = now - ChronoDuration::minutes(12);
        let t_opened_2 = now - ChronoDuration::minutes(5);
        let t_seen = now - ChronoDuration::minutes(2);

        // 1. Open findings across all three areas + stale finding + expired telemetry-lost.
        let mut closed = sample_period(
            FINDING_QUEUE_BACKLOG_PAGING,
            now - ChronoDuration::minutes(15),
            t_seen,
            json!({ "id": FINDING_QUEUE_BACKLOG_PAGING }),
        );
        closed.closed_at = Some(now - ChronoDuration::minutes(1));

        let periods = vec![
            // Stale period (> 20m since lastSeenAt) must be ignored.
            sample_period(
                FINDING_CLICKHOUSE_REFUSED,
                t_old,
                t_old,
                json!({ "id": "x" }),
            ),
            // Closed period must be ignored.
            closed,
            // Active telemetry-lost ended 5m ago (within 10m window) -> Telemetry!
            sample_period(
                "telemetry-lost-clickhouse",
                t_opened_1,
                t_seen,
                json!({
                    "id": "telemetry-lost-clickhouse",
                    "times": { "to": (now - ChronoDuration::minutes(5)).to_rfc3339() }
                }),
            ),
            // Active notifications backlog -> Notifications!
            sample_period(
                FINDING_QUEUE_BACKLOG_NOTIFICATIONS,
                t_opened_2,
                t_seen,
                json!({ "id": FINDING_QUEUE_BACKLOG_NOTIFICATIONS }),
            ),
            // Active global probe behind -> Monitors!
            sample_period(
                "global-probe-behind-us-east",
                t_opened_1,
                t_seen,
                json!({ "id": "global-probe-behind-us-east" }),
            ),
            // Unrelated finding -> ignored!
            sample_period("disk-low", t_opened_1, t_seen, json!({ "id": "disk-low" })),
        ];

        let ans = compute_server_impact(&periods, ServerImpactLive::default(), now);
        assert_eq!(
            ans.telemetry_delayed.as_deref(),
            Some(
                t_opened_1
                    .to_rfc3339_opts(SecondsFormat::Millis, true)
                    .as_str()
            )
        );
        assert_eq!(
            ans.notifications_delayed.as_deref(),
            Some(
                t_opened_2
                    .to_rfc3339_opts(SecondsFormat::Millis, true)
                    .as_str()
            )
        );
        assert_eq!(
            ans.monitors_checked_late.as_deref(),
            Some(
                t_opened_1
                    .to_rfc3339_opts(SecondsFormat::Millis, true)
                    .as_str()
            )
        );

        // 2. Live healthy ClickHouse clears stale open `clickhouse` period; live backpressure triggers Telemetry immediately.
        let ch_period = vec![sample_period(
            FINDING_CLICKHOUSE,
            t_opened_1,
            t_seen,
            json!({ "id": FINDING_CLICKHOUSE }),
        )];
        let cleared = compute_server_impact(
            &ch_period,
            ServerImpactLive {
                clickhouse_down_since: Some(None),
                insert_backpressure_since: Some(None),
            },
            now,
        );
        assert_eq!(cleared, ProjectServerImpactAnswer::default());

        let live_bp = compute_server_impact(
            &[],
            ServerImpactLive {
                clickhouse_down_since: Some(None),
                insert_backpressure_since: Some(Some(t_opened_2)),
            },
            now,
        );
        assert_eq!(
            live_bp.telemetry_delayed.as_deref(),
            Some(
                t_opened_2
                    .to_rfc3339_opts(SecondsFormat::Millis, true)
                    .as_str()
            )
        );
        assert!(live_bp.notifications_delayed.is_none());
        assert!(live_bp.monitors_checked_late.is_none());

        // 3. Expired telemetry-lost (> 10m ago) is no longer reported.
        let expired_lost = vec![sample_period(
            FINDING_TELEMETRY_LOST,
            t_opened_1,
            t_seen,
            json!({
                "id": FINDING_TELEMETRY_LOST,
                "times": { "to": (now - ChronoDuration::minutes(11)).to_rfc3339() }
            }),
        )];
        assert_eq!(
            compute_server_impact(&expired_lost, ServerImpactLive::default(), now),
            ProjectServerImpactAnswer::default()
        );
    }
}
