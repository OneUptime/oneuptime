//! The monitor, monitor template and template change routes, the status
//! timeline engine, monitor groups, probes and packet captures.

use crate::support::*;
use axum::http::StatusCode;
use ou_domain_core::monitors_probes::{
    MonitorStatusTimelineEngine, RecordMonitorStatusInput, TimelineDeleteResult, UptimeSummary,
    MONITOR_CURRENT_STATUS_DELETE_PROTECTED_MESSAGE, MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE,
};
use ou_domain_core::{
    CoreDomainConfig, CoreStore, DomainError, MonitorRecord, MonitorStatusTimelineRow,
};
use serde_json::{json, Value};
use uuid::Uuid;

const NO_ACCESS: &str = "You do not have access to this project.";

const MONITOR: &str = "21000000-0000-4000-8000-000000000001";
const SECOND_MONITOR: &str = "21000000-0000-4000-8000-000000000002";
const KUBERNETES_MONITOR: &str = "21000000-0000-4000-8000-000000000003";
const SERVER_MONITOR: &str = "21000000-0000-4000-8000-000000000004";
const FOREIGN_MONITOR: &str = "21000000-0000-4000-8000-000000000009";
const MISSING: &str = "99999999-9999-4999-8999-999999999999";

const OPERATIONAL: &str = "5a000000-0000-4000-8000-000000000001";
const OFFLINE: &str = "5a000000-0000-4000-8000-000000000002";
const DEGRADED: &str = "5a000000-0000-4000-8000-000000000003";

const MINUTE: i64 = 60_000;
const DAY: i64 = 86_400_000;

#[derive(Clone, Copy)]
enum Verb {
    Get,
    Post,
}

fn request<'a>(fx: &'a Fixture, verb: Verb, uri: &str) -> Call<'a> {
    match verb {
        Verb::Get => fx.get(uri),
        Verb::Post => fx.post(uri),
    }
}

/// The refusals of a route that takes any principal of the project - a
/// member or one of its API keys: nobody signed in (401), no project named
/// (400), and somebody outside the project (422).
async fn assert_needs_a_project_principal(fx: &Fixture, verb: Verb, uri: &str) -> TestResult {
    request(fx, verb, uri)
        .project(PROJECT)
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, "Authentication required.");
    request(fx, verb, uri)
        .bearer(&fx.owner)
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Project ID is required.");
    request(fx, verb, uri)
        .as_outsider()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
    Ok(())
}

/// An active monitor of `kind` in `project`, up, with no template, device or
/// probe.
fn monitor(id: &str, project: &str, name: &str, kind: &str) -> MonitorRecord {
    MonitorRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: name.to_string(),
        monitor_type: kind.to_string(),
        current_monitor_status_id: OPERATIONAL.to_string(),
        is_active: true,
        is_monitoring_off: false,
        monitor_template_id: None,
        network_device_id: None,
        probe_ids: Vec::new(),
        suggested_cloud_resources: Vec::new(),
    }
}

/// A status event of `MONITOR` in `PROJECT`.
fn event(
    id: &str,
    status: &str,
    is_operational: bool,
    starts_at_ms: i64,
    ends_at_ms: Option<i64>,
) -> MonitorStatusTimelineRow {
    MonitorStatusTimelineRow {
        id: id.to_string(),
        project_id: PROJECT.to_string(),
        monitor_id: MONITOR.to_string(),
        monitor_status_id: status.to_string(),
        is_operational,
        is_monitoring_off: false,
        starts_at_ms,
        ends_at_ms,
        state_change_log: None,
    }
}

/// A change of `MONITOR` in `PROJECT` to `status` at `starts_at_ms`.
fn change(status: &str, is_operational: bool, starts_at_ms: i64) -> RecordMonitorStatusInput {
    RecordMonitorStatusInput {
        project_id: PROJECT.to_string(),
        monitor_id: MONITOR.to_string(),
        monitor_status_id: status.to_string(),
        is_operational,
        is_monitoring_off: false,
        starts_at_ms,
        state_change_log: None,
    }
}

/// The message of a 400 refusal, or an error naming what came instead.
fn bad_data<T: std::fmt::Debug>(result: Result<T, DomainError>) -> Res<String> {
    match result {
        Err(DomainError::BadData(message)) => Ok(message),
        other => Err(format!("expected a 400 refusal, got {other:?}").into()),
    }
}

/// `value` as JSON, with the random `id` of each object taken out after
/// checking it is a UUID.
fn without_ids(value: impl serde::Serialize) -> Res<Value> {
    fn strip(value: &mut Value) -> Res<()> {
        match value {
            Value::Array(items) => items.iter_mut().try_for_each(strip),
            Value::Object(map) => {
                let id = map.remove("id").ok_or("no id")?;
                Uuid::parse_str(id.as_str().ok_or("id is not a string")?)?;
                Ok(())
            }
            _ => Err("neither an object nor a list".into()),
        }
    }
    let mut value = serde_json::to_value(value)?;
    strip(&mut value)?;
    Ok(value)
}

/// `MONITOR`, an active API monitor, and `SECOND_MONITOR`, an inactive
/// website monitor with monitoring off, in `PROJECT`; `FOREIGN_MONITOR` in
/// `OTHER_PROJECT`.
fn seed_monitors(fx: &Fixture) {
    fx.store
        .insert_monitor(monitor(MONITOR, PROJECT, "API", "API"));
    fx.store.insert_monitor(MonitorRecord {
        is_active: false,
        is_monitoring_off: true,
        ..monitor(SECOND_MONITOR, PROJECT, "Old site", "Website")
    });
    fx.store
        .insert_monitor(monitor(FOREIGN_MONITOR, OTHER_PROJECT, "Theirs", "API"));
}

async fn stored_monitor(fx: &Fixture, id: &str) -> Res<MonitorRecord> {
    fx.store
        .get_monitor(id)
        .await?
        .ok_or_else(|| "no such monitor".into())
}

async fn timeline(fx: &Fixture, monitor_id: &str) -> Res<Vec<MonitorStatusTimelineRow>> {
    Ok(fx.store.list_monitor_timeline(monitor_id).await?)
}

// ============================================================================
// The status timeline engine
// ============================================================================

/// Each change ends the event before it where it starts, and moves the
/// monitor's current status with it; ids are kept in lower case.
#[tokio::test]
async fn a_status_change_ends_the_previous_event_and_moves_the_monitors_status() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_monitor(monitor(MONITOR, PROJECT, "API", "API"));
    let t0 = fx.now_ms();

    let first = MonitorStatusTimelineEngine::record_status_change(
        &fx.state,
        RecordMonitorStatusInput {
            project_id: PROJECT.to_ascii_uppercase(),
            monitor_id: MONITOR.to_ascii_uppercase(),
            ..change(&OPERATIONAL.to_ascii_uppercase(), true, t0)
        },
    )
    .await?;
    assert_eq!(
        without_ids(&first)?,
        json!({
            "projectId": PROJECT,
            "monitorId": MONITOR,
            "monitorStatusId": OPERATIONAL,
            "isOperational": true,
            "isMonitoringOff": false,
            "startsAtMs": t0,
            "endsAtMs": null,
            "stateChangeLog": null,
        })
    );

    let second = MonitorStatusTimelineEngine::record_status_change(
        &fx.state,
        RecordMonitorStatusInput {
            state_change_log: Some(json!({ "reason": "timeout" })),
            ..change(OFFLINE, false, t0 + MINUTE)
        },
    )
    .await?;
    let rows = timeline(&fx, MONITOR).await?;
    assert_eq!(
        (rows[0].id.as_str(), rows[1].id.as_str()),
        (first.id.as_str(), second.id.as_str())
    );
    assert_eq!(
        without_ids(&rows)?,
        json!([
            {
                "projectId": PROJECT, "monitorId": MONITOR, "monitorStatusId": OPERATIONAL,
                "isOperational": true, "isMonitoringOff": false,
                "startsAtMs": t0, "endsAtMs": t0 + MINUTE, "stateChangeLog": null,
            },
            {
                "projectId": PROJECT, "monitorId": MONITOR, "monitorStatusId": OFFLINE,
                "isOperational": false, "isMonitoringOff": false,
                "startsAtMs": t0 + MINUTE, "endsAtMs": null,
                "stateChangeLog": { "reason": "timeout" },
            },
        ])
    );
    let saved = stored_monitor(&fx, MONITOR).await?;
    assert_eq!(
        (
            saved.current_monitor_status_id.as_str(),
            saved.is_monitoring_off
        ),
        (OFFLINE, false)
    );
    Ok(())
}

/// The same status twice is refused - the probe's ingest takes that answer
/// as "nothing to do" - unless monitoring was turned off or on in between.
#[tokio::test]
async fn the_same_status_twice_is_refused_unless_monitoring_was_switched() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_monitor(monitor(MONITOR, PROJECT, "API", "API"));
    let t0 = fx.now_ms();
    MonitorStatusTimelineEngine::record_status_change(&fx.state, change(OPERATIONAL, true, t0))
        .await?;

    let again = MonitorStatusTimelineEngine::record_status_change(
        &fx.state,
        change(&OPERATIONAL.to_ascii_uppercase(), true, t0 + MINUTE),
    )
    .await;
    assert_eq!(
        bad_data(again)?,
        MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE
    );
    assert_eq!(timeline(&fx, MONITOR).await?.len(), 1);

    let switched_off = MonitorStatusTimelineEngine::record_status_change(
        &fx.state,
        RecordMonitorStatusInput {
            is_monitoring_off: true,
            ..change(OPERATIONAL, true, t0 + MINUTE)
        },
    )
    .await?;
    assert!(switched_off.is_monitoring_off);
    let saved = stored_monitor(&fx, MONITOR).await?;
    assert_eq!(
        (
            saved.current_monitor_status_id.as_str(),
            saved.is_monitoring_off
        ),
        (OPERATIONAL, true)
    );
    assert_eq!(
        timeline(&fx, MONITOR).await?[0].ends_at_ms,
        Some(t0 + MINUTE)
    );
    Ok(())
}

/// A monitor with no record behind it still gets its timeline; there is no
/// monitor to move.
#[tokio::test]
async fn a_status_change_of_an_unknown_monitor_records_the_event_alone() -> TestResult {
    let fx = Fixture::new()?;
    let row = MonitorStatusTimelineEngine::record_status_change(
        &fx.state,
        change(DEGRADED, false, fx.now_ms()),
    )
    .await?;
    assert_eq!(row.monitor_status_id, DEGRADED);
    assert_eq!(timeline(&fx, MONITOR).await?.len(), 1);
    assert!(fx.store.get_monitor(MONITOR).await?.is_none());
    Ok(())
}

/// A synthetic monitor's screenshots are dropped from the log stored with
/// the event, and the run says so; nothing else is touched.
#[tokio::test]
async fn a_status_change_stores_its_log_without_synthetic_screenshots() -> TestResult {
    let fx = Fixture::new()?;
    let row = MonitorStatusTimelineEngine::record_status_change(
        &fx.state,
        RecordMonitorStatusInput {
            state_change_log: Some(json!({
                "syntheticMonitorResponse": [
                    { "screenshots": { "home": "aGVsbG8=" }, "logMessages": ["ok"] },
                ],
            })),
            ..change(OPERATIONAL, true, fx.now_ms())
        },
    )
    .await?;
    let expected = json!({
        "syntheticMonitorResponse": [
            { "logMessages": ["ok"], "areScreenshotsOmitted": true },
        ],
    });
    assert_eq!(row.state_change_log.as_ref(), Some(&expected));
    assert_eq!(
        timeline(&fx, MONITOR).await?[0].state_change_log.as_ref(),
        Some(&expected)
    );
    Ok(())
}

/// Only a synthetic run's own `screenshots` object goes; an empty one goes
/// without a mark, and anything that is not one stays.
#[test]
fn only_a_synthetic_runs_screenshots_are_stripped() {
    let log = json!({
        "syntheticMonitorResponse": [
            { "screenshots": { "a": "x" }, "result": [{ "screenshots": { "b": "y" } }] },
            { "screenshots": {}, "durationMs": 10 },
            { "screenshots": "not-an-object" },
            "a run that is not an object",
            7,
        ],
        "customCodeMonitorResponse": { "screenshots": { "c": "z" } },
        "nested": [{ "syntheticMonitorResponse": [{ "screenshots": { "d": "w" } }] }],
        "notAList": { "syntheticMonitorResponse": { "screenshots": { "e": "v" } } },
        "flag": true,
        "count": 3,
    });
    assert_eq!(
        MonitorStatusTimelineEngine::strip_synthetic_screenshots(&log),
        json!({
            "syntheticMonitorResponse": [
                { "result": [{ "screenshots": { "b": "y" } }], "areScreenshotsOmitted": true },
                { "durationMs": 10 },
                { "screenshots": "not-an-object" },
                "a run that is not an object",
                7,
            ],
            "customCodeMonitorResponse": { "screenshots": { "c": "z" } },
            "nested": [{ "syntheticMonitorResponse": [{ "areScreenshotsOmitted": true }] }],
            "notAList": { "syntheticMonitorResponse": { "screenshots": { "e": "v" } } },
            "flag": true,
            "count": 3,
        })
    );
}

/// The walk goes twelve levels down and no further: a run deeper than that
/// keeps its screenshots.
#[test]
fn screenshots_deeper_than_twelve_levels_are_left_alone() {
    fn nest(value: Value, levels: usize) -> Value {
        (0..levels).fold(value, |inner, _| json!({ "n": inner }))
    }
    let run = json!({ "syntheticMonitorResponse": [{ "screenshots": { "a": "x" } }] });
    let stripped = json!({ "syntheticMonitorResponse": [{ "areScreenshotsOmitted": true }] });
    assert_eq!(
        MonitorStatusTimelineEngine::strip_synthetic_screenshots(&nest(run.clone(), 12)),
        nest(stripped, 12)
    );
    assert_eq!(
        MonitorStatusTimelineEngine::strip_synthetic_screenshots(&nest(run.clone(), 13)),
        nest(run, 13)
    );
}

/// Time with monitoring off is left out of uptime; an open event runs to
/// the window's end, and what lies outside the window is cut off.
#[test]
fn uptime_leaves_out_the_time_monitoring_is_off() {
    let t0 = START_MS as i64;
    let rows = vec![
        event(
            "e0",
            OFFLINE,
            false,
            t0 - 10 * MINUTE,
            Some(t0 - 5 * MINUTE),
        ),
        event("e1", OPERATIONAL, true, t0 - MINUTE, Some(t0 + MINUTE)),
        MonitorStatusTimelineRow {
            is_monitoring_off: true,
            ..event("e2", OFFLINE, false, t0 + MINUTE, Some(t0 + 2 * MINUTE))
        },
        event("e3", OFFLINE, false, t0 + 2 * MINUTE, None),
    ];
    assert_eq!(
        MonitorStatusTimelineEngine::compute_uptime_summary(&rows, t0, t0 + 3 * MINUTE),
        UptimeSummary {
            monitored_ms: 2 * MINUTE,
            operational_ms: MINUTE,
            downtime_ms: MINUTE,
            monitoring_off_ms: MINUTE,
            uptime_percentage: 50.0,
        }
    );
    assert_eq!(
        MonitorStatusTimelineEngine::compute_uptime_summary(&rows, t0, t0 + 2 * MINUTE),
        UptimeSummary {
            monitored_ms: MINUTE,
            operational_ms: MINUTE,
            downtime_ms: 0,
            monitoring_off_ms: MINUTE,
            uptime_percentage: 100.0,
        }
    );
}

/// With nothing monitored in the window - no events, or monitoring off
/// throughout - uptime is 100%.
#[test]
fn uptime_with_nothing_monitored_is_a_hundred_percent() {
    let t0 = START_MS as i64;
    let none = UptimeSummary {
        monitored_ms: 0,
        operational_ms: 0,
        downtime_ms: 0,
        monitoring_off_ms: 0,
        uptime_percentage: 100.0,
    };
    assert_eq!(
        MonitorStatusTimelineEngine::compute_uptime_summary(&[], t0, t0 + MINUTE),
        none
    );
    let off = MonitorStatusTimelineRow {
        is_monitoring_off: true,
        ..event("e1", OFFLINE, false, t0, None)
    };
    assert_eq!(
        MonitorStatusTimelineEngine::compute_uptime_summary(&[off], t0, t0 + MINUTE),
        UptimeSummary {
            monitoring_off_ms: MINUTE,
            ..none
        }
    );
}

/// Deleting events keeps the monitor's current one - the open event - and
/// deletes the rest asked for; ids match in any case.
#[tokio::test]
async fn deleting_status_events_keeps_the_current_one() -> TestResult {
    let fx = Fixture::new()?;
    let t0 = fx.now_ms();
    let rows = vec![
        event("a", OPERATIONAL, true, t0, Some(t0 + MINUTE)),
        event("b", OFFLINE, false, t0 + MINUTE, Some(t0 + 2 * MINUTE)),
        event("c", OPERATIONAL, true, t0 + 2 * MINUTE, None),
    ];
    fx.store.save_monitor_timeline(MONITOR, rows).await?;

    let result = MonitorStatusTimelineEngine::delete_timeline_rows(
        &fx.state,
        MONITOR,
        &["A".to_string(), "unknown".to_string()],
    )
    .await?;
    assert_eq!(
        result,
        TimelineDeleteResult {
            deleted_count: 1,
            kept_current_row_ids: Vec::new(),
        }
    );
    let ids = |rows: Vec<MonitorStatusTimelineRow>| -> Vec<String> {
        rows.into_iter().map(|r| r.id).collect()
    };
    assert_eq!(ids(timeline(&fx, MONITOR).await?), ["b", "c"]);

    let result = MonitorStatusTimelineEngine::delete_timeline_rows(
        &fx.state,
        MONITOR,
        &["b".to_string(), "C".to_string()],
    )
    .await?;
    assert_eq!(
        result,
        TimelineDeleteResult {
            deleted_count: 1,
            kept_current_row_ids: vec!["c".to_string()],
        }
    );
    assert_eq!(ids(timeline(&fx, MONITOR).await?), ["c"]);
    Ok(())
}

/// Asking to delete only the current event is refused, and nothing goes.
/// With every event closed, the newest is the current one. Node lets the
/// newest event go and makes the one before it current; this pins the
/// port's rule until that is ported.
#[tokio::test]
async fn deleting_only_the_current_status_event_is_refused() -> TestResult {
    let fx = Fixture::new()?;
    let t0 = fx.now_ms();
    fx.store
        .save_monitor_timeline(
            MONITOR,
            vec![
                event("a", OPERATIONAL, true, t0, Some(t0 + MINUTE)),
                event("b", OFFLINE, false, t0 + MINUTE, Some(t0 + 2 * MINUTE)),
            ],
        )
        .await?;
    let refused = MonitorStatusTimelineEngine::delete_timeline_rows(
        &fx.state,
        MONITOR,
        &["b".to_string(), "B".to_string()],
    )
    .await;
    assert_eq!(
        bad_data(refused)?,
        MONITOR_CURRENT_STATUS_DELETE_PROTECTED_MESSAGE
    );
    assert_eq!(timeline(&fx, MONITOR).await?.len(), 2);

    let nothing =
        MonitorStatusTimelineEngine::delete_timeline_rows(&fx.state, "no-events", &["a".into()])
            .await?;
    assert_eq!(
        nothing,
        TimelineDeleteResult {
            deleted_count: 0,
            kept_current_row_ids: Vec::new(),
        }
    );
    Ok(())
}

// ============================================================================
// MonitorAPI
// ============================================================================

/// The query is handed to the AI converter with its format, `promql` when
/// none is given.
#[tokio::test]
async fn a_project_principal_converts_a_query_with_ai() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/monitor/import/convert-query-with-ai";
    let reply = fx
        .post(uri)
        .as_member()
        .json(json!({ "query": "avg:system.cpu.user{*}", "sourceFormat": "datadog" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "projectId": PROJECT,
            "sourceFormat": "datadog",
            "convertedQuery": "oneuptime_metric(avg:system.cpu.user{*})",
            "confidence": 0.95,
        })
    );
    let reply = fx
        .post(uri)
        .as_api_key()
        .json(json!({ "query": "up" }))
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({
            "projectId": PROJECT,
            "sourceFormat": "promql",
            "convertedQuery": "oneuptime_metric(up)",
            "confidence": 0.95,
        })
    );

    for body in [json!({}), json!({ "query": "  " }), json!({ "query": 3 })] {
        fx.post(uri)
            .as_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "query is required.");
    }
    fx.post(uri)
        .as_owner()
        .raw(b"{not json")
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid JSON request body.");
    fx.post(uri)
        .as_owner()
        .json(json!(["up"]))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        );
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// Not ported from Node yet: a stand-in that counts the project's monitors
/// and calls every active one covered.
#[tokio::test]
async fn recommendation_coverage_counts_the_projects_active_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let uri = "/api/monitor/recommendation-coverage";
    let reply = fx.post(uri).as_api_key().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "projectId": PROJECT,
            "totalMonitors": 2,
            "activeMonitors": 1,
            "coveredRecommendations": 1,
        })
    );
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// Not ported from Node yet: a stand-in that lists the project's
/// Kubernetes monitors, whatever the cluster.
#[tokio::test]
async fn kubernetes_warning_event_monitors_are_the_projects_kubernetes_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    fx.store.insert_monitor(monitor(
        KUBERNETES_MONITOR,
        PROJECT,
        "Cluster events",
        "kubernetes",
    ));
    fx.store.insert_monitor(monitor(
        FOREIGN_MONITOR,
        OTHER_PROJECT,
        "Their cluster",
        "Kubernetes",
    ));
    let uri = "/api/monitor/kubernetes-warning-events-monitors";
    let reply = fx
        .post(uri)
        .as_member()
        .json(json!({ "clusterId": "prod-eu" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "clusterId": "prod-eu",
            "monitors": [{ "id": KUBERNETES_MONITOR, "name": "Cluster events" }],
        })
    );
    let reply = fx.post(uri).as_member().send().await?;
    assert_eq!(reply.json["clusterId"], "default");
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// Not ported from Node yet: a stand-in that lists the project's server
/// monitors, whatever the host.
#[tokio::test]
async fn host_service_monitors_are_the_projects_server_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    fx.store
        .insert_monitor(monitor(SERVER_MONITOR, PROJECT, "web-01", "Server"));
    let uri = "/api/monitor/host-service-monitors";
    let reply = fx
        .post(uri)
        .as_member()
        .json(json!({ "hostId": "host-1" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "hostId": "host-1",
            "monitors": [{ "id": SERVER_MONITOR, "name": "web-01" }],
        })
    );
    let reply = fx.post(uri).as_member().send().await?;
    assert_eq!(reply.json["hostId"], "");
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// Not ported from Node yet: a stand-in that never finds an open incident
/// or alert.
#[tokio::test]
async fn a_series_has_no_open_records() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/monitor/series-open-records";
    let reply = fx
        .post(uri)
        .as_member()
        .json(json!({ "monitorId": MONITOR }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "projectId": PROJECT,
            "monitorId": MONITOR,
            "openIncidents": [],
            "openAlerts": [],
        })
    );
    let reply = fx.post(uri).as_member().send().await?;
    assert_eq!(reply.json["monitorId"], "");
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// Not ported from Node yet: a stand-in that lists every monitor of the
/// project with its switches.
#[tokio::test]
async fn listing_telemetry_lists_the_projects_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let uri = "/api/monitor/list-telemetry";
    let reply = fx.post(uri).as_member().send().await?;
    reply.assert_ok();
    let mut items = reply.json["items"].as_array().ok_or("no items")?.clone();
    items.sort_by_key(|item| item["monitorId"].to_string());
    assert_eq!(
        items,
        [
            json!({ "monitorId": MONITOR, "name": "API", "isActive": true, "isMonitoringOff": false }),
            json!({
                "monitorId": SECOND_MONITOR,
                "name": "Old site",
                "isActive": false,
                "isMonitoringOff": true,
            }),
        ]
    );
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// The project's active monitors against one configured limit. Node reads
/// the limit of the project's plan (`ActiveMonitorLimit`), which is not
/// ported yet.
#[tokio::test]
async fn the_active_monitor_limit_counts_the_projects_active_monitors() -> TestResult {
    let uri = "/api/monitor/active-monitor-limit";
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let reply = fx.get(uri).as_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "currentCount": 1, "limit": 100, "remaining": 99, "isLimitReached": false })
    );
    assert_needs_a_project_principal(&fx, Verb::Get, uri).await?;

    let fx = Fixture::build(
        CoreDomainConfig {
            active_monitor_limit: 1,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    seed_monitors(&fx);
    let reply = fx.get(uri).as_api_key().send().await?;
    assert_eq!(
        reply.json,
        json!({ "currentCount": 1, "limit": 1, "remaining": 0, "isLimitReached": true })
    );
    Ok(())
}

/// A monitor of the caller's project is refreshed through its probes; any
/// other id is not found.
#[tokio::test]
async fn a_monitor_of_the_project_is_refreshed() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let uri = format!("/api/monitor/refresh-status/{MONITOR}");
    let reply = fx.get(&uri).as_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "monitorId": MONITOR, "refreshed": true })
    );
    for id in [FOREIGN_MONITOR, MISSING] {
        fx.get(&format!("/api/monitor/refresh-status/{id}"))
            .as_owner()
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Monitor not found.");
    }
    fx.get("/api/monitor/refresh-status/nope")
        .as_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid monitorId.");
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await
}

/// Uptime over the thirty days to now, or over `startMs`..`endMs`; values
/// that are not numbers fall back to those defaults.
#[tokio::test]
async fn a_monitors_uptime_is_summed_over_a_window() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let t = fx.now_ms();
    fx.store
        .save_monitor_timeline(
            MONITOR,
            vec![
                event("e1", OPERATIONAL, true, t - 40 * DAY, Some(t - 15 * DAY)),
                event("e2", OFFLINE, false, t - 15 * DAY, None),
            ],
        )
        .await?;
    let uri = format!("/api/monitor/uptime-summary/{MONITOR}");
    let thirty_days = json!({
        "monitorId": MONITOR,
        "summary": {
            "monitoredMs": 30 * DAY,
            "operationalMs": 15 * DAY,
            "downtimeMs": 15 * DAY,
            "monitoringOffMs": 0,
            "uptimePercentage": 50.0,
        },
    });
    let reply = fx.get(&uri).as_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, thirty_days);
    let reply = fx
        .get(&format!("{uri}?startMs=never&endMs=soon"))
        .as_member()
        .send()
        .await?;
    assert_eq!(reply.json, thirty_days);

    let reply = fx
        .get(&format!(
            "{uri}?startMs={}&endMs={}",
            t - 18 * DAY,
            t - 14 * DAY
        ))
        .as_api_key()
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({
            "monitorId": MONITOR,
            "summary": {
                "monitoredMs": 4 * DAY,
                "operationalMs": 3 * DAY,
                "downtimeMs": DAY,
                "monitoringOffMs": 0,
                "uptimePercentage": 75.0,
            },
        })
    );

    fx.get(&format!("/api/monitor/uptime-summary/{FOREIGN_MONITOR}"))
        .as_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Monitor not found.");
    fx.get("/api/monitor/uptime-summary/nope")
        .as_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid monitorId.");
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await
}

/// Not ported from Node yet: a stand-in that returns the cloud resources
/// stored on the monitor.
#[tokio::test]
async fn a_monitors_cloud_resource_suggestions_are_those_stored_on_it() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    fx.store.insert_monitor(MonitorRecord {
        suggested_cloud_resources: vec!["arn:aws:ec2:us-east-1:1:instance/i-1".to_string()],
        ..monitor(MONITOR, PROJECT, "API", "API")
    });
    let uri = format!("/api/monitor/cloud-resource-suggestions/{MONITOR}");
    let reply = fx.get(&uri).as_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "monitorId": MONITOR,
            "suggestions": ["arn:aws:ec2:us-east-1:1:instance/i-1"],
        })
    );
    fx.get(&format!(
        "/api/monitor/cloud-resource-suggestions/{FOREIGN_MONITOR}"
    ))
    .as_owner()
    .send()
    .await?
    .assert_error(StatusCode::NOT_FOUND, "Monitor not found.");
    fx.get("/api/monitor/cloud-resource-suggestions/nope")
        .as_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid monitorId.");
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await
}
