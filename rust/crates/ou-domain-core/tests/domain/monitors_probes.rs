//! The monitor, monitor template and template change routes, the status
//! timeline engine, monitor groups, probes and packet captures.

use crate::support::*;
use axum::http::StatusCode;
use ou_base_api::ProjectAuthState;
use ou_db_pg::{find_table, AuditEvent, AuditUpdate, PlanType, UserPermission};
use ou_domain_core::monitors_probes::{
    project_gone_message, AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE,
    DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE, MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE,
    MONITOR_TEMPLATE_UNREACHABLE_MESSAGE, MOVE_AUTO_IMPORT_RULE_REFUSED_MESSAGE,
    NO_PLAN_YET_MESSAGE, PACKET_CAPTURE_FILE_GONE_MESSAGE, PACKET_CAPTURE_NOT_FOUND_MESSAGE,
    PLAN_ID_INVALID_MESSAGE, PROBE_READ_PERMISSIONS, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE,
};
use ou_domain_core::monitors_probes::{
    MonitorStatusTimelineEngine, RecordMonitorStatusInput,
    MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE,
};
use ou_domain_core::not_served::AI_QUERY_CONVERSION_NOT_SERVED_MESSAGE;
use ou_domain_core::pg_store::REFERS_TO_NOTHING_MESSAGE;
use ou_domain_core::{
    AuditLogEntry, AutoImportRuleRecord, CoreDomainConfig, DomainError, MonitorGroupRecord,
    MonitorRecord, MonitorStatusRecord, MonitorStatusTimelineRow, MonitorTemplateChangeRecord,
    MonitorTemplateRecord, PacketCaptureRecord, ProbeRecord, ProjectPlanLimits, ProjectRecord,
    StoredFileRecord,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const NO_ACCESS: &str = "You are not authorized to access this project's data.";
const READ_ONLY: &str = "This credential is read-only and cannot perform write operations.";
/// Node's refusal of a write through a read-only MCP grant.
const READ_ONLY_MCP: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";
const MASTER_ONLY: &str = "Unauthorized: Only master admins can perform this action.";
const NOT_A_MEMBER: &str = "You are not authorized to access this project's data.";
/// Node's refusal of a record of another project, or of none.
const NOT_THIS_PROJECTS: &str = "You are not authorized to access this project's data.";
/// Node's refusals of the packet capture routes
/// (`Types/PacketCapture/PacketCapturePermissions.ts`).
const STOP_REFUSED: &str = "You do not have permission to stop packet captures. Ask a Project Admin for the Start Packet Capture permission.";
const DOWNLOAD_REFUSED: &str = "You do not have permission to download packet captures. Ask a Project Admin for the Download Packet Capture permission.";

const MONITOR: &str = "21000000-0000-4000-8000-000000000001";
const SECOND_MONITOR: &str = "21000000-0000-4000-8000-000000000002";
const KUBERNETES_MONITOR: &str = "21000000-0000-4000-8000-000000000003";
const SERVER_MONITOR: &str = "21000000-0000-4000-8000-000000000004";
const FOREIGN_MONITOR: &str = "21000000-0000-4000-8000-000000000009";
const MISSING: &str = "99999999-9999-4999-8999-999999999999";

const TEMPLATE: &str = "23000000-0000-4000-8000-000000000001";
const OTHER_TEMPLATE: &str = "23000000-0000-4000-8000-000000000002";
const FOREIGN_TEMPLATE: &str = "23000000-0000-4000-8000-000000000009";

const CHANGE: &str = "24000000-0000-4000-8000-000000000001";
const STOPPED_CHANGE: &str = "24000000-0000-4000-8000-000000000002";
const OTHER_TEMPLATES_CHANGE: &str = "24000000-0000-4000-8000-000000000003";
const FOREIGN_CHANGE: &str = "24000000-0000-4000-8000-000000000009";
const RULE: &str = "25000000-0000-4000-8000-000000000001";

const PROJECT_PROBE: &str = "31000000-0000-4000-8000-000000000001";
const GLOBAL_PROBE: &str = "31000000-0000-4000-8000-000000000002";
const OTHER_GLOBAL_PROBE: &str = "31000000-0000-4000-8000-000000000003";
const FOREIGN_PROBE: &str = "31000000-0000-4000-8000-000000000009";
/// Flagged global, yet a project's: not a global probe.
const OWNED_GLOBAL_PROBE: &str = "31000000-0000-4000-8000-000000000004";
/// A global probe whose ID reads differently in capitals.
const LETTERED_GLOBAL_PROBE: &str = "31000000-0000-4000-8000-0000000000ab";

const CAPTURE: &str = "32000000-0000-4000-8000-000000000001";
const RUNNING_CAPTURE: &str = "32000000-0000-4000-8000-000000000002";
const PENDING_CAPTURE: &str = "32000000-0000-4000-8000-000000000003";
const FAILED_CAPTURE: &str = "32000000-0000-4000-8000-000000000008";
const FOREIGN_CAPTURE: &str = "32000000-0000-4000-8000-000000000009";
const PCAP_FILE: &str = "33000000-0000-4000-8000-000000000001";
const FOREIGN_PCAP_FILE: &str = "33000000-0000-4000-8000-000000000009";
/// The first bytes of a pcap file, little-endian.
const PCAP_BYTES: [u8; 4] = [0xd4, 0xc3, 0xb2, 0xa1];

const GROUP: &str = "22000000-0000-4000-8000-000000000001";
const EMPTY_GROUP: &str = "22000000-0000-4000-8000-000000000002";
const FOREIGN_GROUP: &str = "22000000-0000-4000-8000-000000000009";

const OPERATIONAL: &str = "5a000000-0000-4000-8000-000000000001";
const OFFLINE: &str = "5a000000-0000-4000-8000-000000000002";
const DEGRADED: &str = "5a000000-0000-4000-8000-000000000003";

/// Why a status event marks monitoring turned off, and back on, when no
/// person is named (Node's `getMonitoringSwitchRootCause`).
const TURNED_OFF: &str = "Monitoring is off. Nothing checks the monitor until it is turned back on, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out.";
const TURNED_ON: &str = "Monitoring was turned back on. Uptime, status pages and SLOs count the monitor's time again from here.";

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
        .assert_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        );
    request(fx, verb, uri)
        .bearer(&fx.owner)
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Project ID is required. Please pass the project ID in the 'tenantid' header.",
        );
    request(fx, verb, uri)
        .by_outsider()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
    Ok(())
}

/// A monitor of `kind` in `project`, up, with no template, device or probe:
/// active unless it is Manual, as Node counts active monitors.
fn monitor(id: &str, project: &str, name: &str, kind: &str) -> MonitorRecord {
    MonitorRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: name.to_string(),
        monitor_type: kind.to_string(),
        current_monitor_status_id: OPERATIONAL.to_string(),
        is_active: kind != "Manual",
        ..MonitorRecord::default()
    }
}

/// The steps of a monitor with this one, as the column holds them (`MonitorSteps.toDatabase`).
fn stored_steps(step: Value) -> Option<Value> {
    Some(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }] },
    }))
}

/// The ID of the status event called `name` here: a UUID, as every ID of
/// Node's is, ending in `name`'s bytes in hex.
fn event_id(name: &str) -> String {
    let hex: String = name.bytes().map(|b| format!("{b:02x}")).collect();
    format!("e0000000-0000-4000-8000-{hex:0>12}")
}

/// A status event of `MONITOR` in `PROJECT`, called `name`.
fn event(
    name: &str,
    status: &str,
    is_operational: bool,
    starts_at_ms: i64,
    ends_at_ms: Option<i64>,
) -> MonitorStatusTimelineRow {
    MonitorStatusTimelineRow {
        id: event_id(name),
        project_id: PROJECT.to_string(),
        monitor_id: MONITOR.to_string(),
        monitor_status_id: status.to_string(),
        is_operational,
        is_monitoring_off: false,
        starts_at_ms,
        ends_at_ms,
        ..MonitorStatusTimelineRow::default()
    }
}

/// A change of `MONITOR` in `PROJECT` to `status` at `starts_at_ms`.
fn change(status: &str, is_operational: bool, starts_at_ms: i64) -> RecordMonitorStatusInput {
    RecordMonitorStatusInput {
        project_id: PROJECT.to_string(),
        monitor_id: MONITOR.to_string(),
        monitor_status_id: status.to_string(),
        is_operational,
        starts_at_ms,
        ..RecordMonitorStatusInput::default()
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

/// `MONITOR`, an active API monitor, and `SECOND_MONITOR`, a manual one
/// (so not active) with monitoring off, in `PROJECT`; `FOREIGN_MONITOR` in
/// `OTHER_PROJECT`.
fn seed_monitors(fx: &Fixture) {
    fx.store.insert_monitor_status(MonitorStatusRecord {
        id: OPERATIONAL.to_string(),
        project_id: PROJECT.to_string(),
        name: "Operational".to_string(),
        color: "#2ecc71".to_string(),
        is_operational_state: true,
        is_offline_state: false,
        priority: 1,
    });
    fx.store.insert_monitor_status(MonitorStatusRecord {
        id: DEGRADED.to_string(),
        project_id: PROJECT.to_string(),
        name: "Degraded".to_string(),
        color: "#f1c40f".to_string(),
        is_operational_state: false,
        is_offline_state: false,
        priority: 2,
    });
    fx.store.insert_monitor_status(MonitorStatusRecord {
        id: OFFLINE.to_string(),
        project_id: PROJECT.to_string(),
        name: "Offline".to_string(),
        color: "#e74c3c".to_string(),
        is_operational_state: false,
        is_offline_state: true,
        priority: 3,
    });
    fx.store
        .insert_monitor(monitor(MONITOR, PROJECT, "API", "API"));
    fx.store.insert_monitor(MonitorRecord {
        is_monitoring_off: true,
        ..monitor(SECOND_MONITOR, PROJECT, "Old site", "Manual")
    });
    fx.store
        .insert_monitor(monitor(FOREIGN_MONITOR, OTHER_PROJECT, "Theirs", "API"));
}

/// The refusals of a route that changes something for any principal of the
/// project: those of [`assert_needs_a_project_principal`], and a read-only
/// credential (422).
async fn assert_needs_a_writing_project_principal(
    fx: &Fixture,
    verb: Verb,
    uri: &str,
) -> TestResult {
    assert_needs_a_project_principal(fx, verb, uri).await?;
    request(fx, verb, uri)
        .with_read_only_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY);
    request(fx, verb, uri)
        .through_read_only_mcp()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY_MCP);
    Ok(())
}

fn template(id: &str, project: &str, name: &str, linked: &[&str]) -> MonitorTemplateRecord {
    MonitorTemplateRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: name.to_string(),
        linked_monitor_ids: linked.iter().map(|m| m.to_string()).collect(),
        last_synced_at_ms: None,
        label_ids: Vec::new(),
        ..MonitorTemplateRecord::default()
    }
}

/// [`seed_monitors`], with `MONITOR` linked to `TEMPLATE`; `OTHER_TEMPLATE`
/// links nothing, and `FOREIGN_TEMPLATE` is `OTHER_PROJECT`'s.
fn seed_templates(fx: &Fixture) {
    seed_monitors(fx);
    fx.store.insert_monitor(MonitorRecord {
        monitor_template_id: Some(TEMPLATE.to_string()),
        ..monitor(MONITOR, PROJECT, "API", "API")
    });
    fx.store
        .insert_monitor_template(template(TEMPLATE, PROJECT, "HTTP", &[MONITOR]));
    fx.store
        .insert_monitor_template(template(OTHER_TEMPLATE, PROJECT, "Ping", &[]));
    fx.store.insert_monitor_template(template(
        FOREIGN_TEMPLATE,
        OTHER_PROJECT,
        "Theirs",
        &[FOREIGN_MONITOR],
    ));
}

async fn stored_template(fx: &Fixture, id: &str) -> Res<MonitorTemplateRecord> {
    fx.store
        .get_monitor_template(id)
        .await?
        .ok_or_else(|| "no such template".into())
}

fn template_change(
    id: &str,
    project: &str,
    template_id: &str,
    status: &str,
) -> MonitorTemplateChangeRecord {
    MonitorTemplateChangeRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        monitor_template_id: template_id.to_string(),
        status: status.to_string(),
        target_monitor_ids: vec![MONITOR.to_string()],
        retry_count: 0,
        ..MonitorTemplateChangeRecord::default()
    }
}

/// A running change of `TEMPLATE` (`CHANGE`) and a stopped one, a running
/// change of `OTHER_TEMPLATE`, and a running change in `OTHER_PROJECT`.
async fn seed_template_changes(fx: &Fixture) -> TestResult {
    for change in [
        template_change(CHANGE, PROJECT, TEMPLATE, "Running"),
        template_change(STOPPED_CHANGE, PROJECT, TEMPLATE, "Stopped"),
        template_change(OTHER_TEMPLATES_CHANGE, PROJECT, OTHER_TEMPLATE, "Running"),
        template_change(FOREIGN_CHANGE, OTHER_PROJECT, TEMPLATE, "Running"),
    ] {
        fx.store.upsert_monitor_template_change(change).await?;
    }
    Ok(())
}

async fn stored_template_change(fx: &Fixture, id: &str) -> Res<MonitorTemplateChangeRecord> {
    fx.store
        .get_monitor_template_change(id)
        .await?
        .ok_or_else(|| "no such template change".into())
}

/// The `id`s of a list of objects, in order.
fn ids_of(list: &Value) -> Res<Vec<String>> {
    list.as_array()
        .ok_or("not a list")?
        .iter()
        .map(|item| {
            item["id"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| "an item without an id".into())
        })
        .collect()
}

fn group(id: &str, project: &str, monitor_ids: &[&str]) -> MonitorGroupRecord {
    MonitorGroupRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: format!("Group {id}"),
        monitor_ids: monitor_ids.iter().map(|m| m.to_string()).collect(),
        label_ids: Vec::new(),
    }
}

/// [`seed_monitors`], and `GROUP`, which names `MONITOR`, `SECOND_MONITOR`,
/// another project's monitor and one that does not exist; `EMPTY_GROUP`,
/// which names none; `FOREIGN_GROUP` in `OTHER_PROJECT`.
fn seed_groups(fx: &Fixture) {
    seed_monitors(fx);
    fx.store.insert_monitor_group(group(
        GROUP,
        PROJECT,
        &[MONITOR, SECOND_MONITOR, FOREIGN_MONITOR, MISSING],
    ));
    fx.store
        .insert_monitor_group(group(EMPTY_GROUP, PROJECT, &[]));
    fx.store
        .insert_monitor_group(group(FOREIGN_GROUP, OTHER_PROJECT, &[FOREIGN_MONITOR]));
}

/// The refusals of a route about one monitor group, besides its gates: an
/// id that is not a UUID, and a group of another project or none.
async fn assert_names_a_group_of_the_project(fx: &Fixture, verb: Verb, route: &str) -> TestResult {
    request(fx, verb, &format!("/api/monitor-group/{route}/nope"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid monitorGroupId.");
    for id in [FOREIGN_GROUP, MISSING] {
        request(fx, verb, &format!("/api/monitor-group/{route}/{id}"))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Monitor group not found.");
    }
    Ok(())
}

/// The refusals of a route for a master administrator's session: a request
/// with no access token (no credentials, the master API key, a project API
/// key) gets 401, and anybody else signed in gets 422.
async fn assert_needs_a_master_administrators_session(
    fx: &Fixture,
    verb: Verb,
    uri: &str,
) -> TestResult {
    for caller in [
        request(fx, verb, uri),
        request(fx, verb, uri).with_master_api_key(),
        request(fx, verb, uri).with_api_key(),
    ] {
        caller.send().await?.assert_error(
            StatusCode::UNAUTHORIZED,
            "Unauthorized: Access token is required.",
        );
    }
    request(fx, verb, uri)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    Ok(())
}

fn probe(id: &str, project: Option<&str>, name: &str, is_global: bool) -> ProbeRecord {
    ProbeRecord {
        id: id.to_string(),
        project_id: project.map(str::to_string),
        name: name.to_string(),
        is_global_probe: is_global,
        connection_status: "Connected".to_string(),
        device_poll_capacity: 100,
        active_device_polls: 12,
        self_checks: vec![json!({ "check": "icmp", "ok": true })],
        key_refusal: None,
        recent_problems: vec![json!({ "level": "warn", "message": "slow DNS" })],
        ..ProbeRecord::default()
    }
}

/// `PROJECT_PROBE`, `PROJECT`'s own; `FOREIGN_PROBE`, `OTHER_PROJECT`'s;
/// and two global probes, `GLOBAL_PROBE` and `OTHER_GLOBAL_PROBE`, which
/// has lost its connection.
fn seed_probes(fx: &Fixture) {
    fx.store.insert_probe(ProbeRecord {
        key_refusal: Some(json!({ "at": "2026-01-01T00:00:00Z", "fromAddress": "10.0.0.9" })),
        ..probe(PROJECT_PROBE, Some(PROJECT), "Office", false)
    });
    fx.store
        .insert_probe(probe(FOREIGN_PROBE, Some(OTHER_PROJECT), "Theirs", false));
    fx.store
        .insert_probe(probe(GLOBAL_PROBE, None, "US East", true));
    fx.store.insert_probe(ProbeRecord {
        connection_status: "Disconnected".to_string(),
        active_device_polls: 0,
        ..probe(OTHER_GLOBAL_PROBE, None, "EU West", true)
    });
}

fn pcap_file(id: &str, project: Option<&str>, name: &str) -> StoredFileRecord {
    StoredFileRecord {
        id: id.to_string(),
        project_id: project.map(str::to_string),
        uploader_user_id: None,
        image_access_token: None,
        is_public: false,
        is_icon: false,
        name: name.to_string(),
        mime_type: "application/vnd.tcpdump.pcap".to_string(),
        bytes: PCAP_BYTES.to_vec(),
        readable_record_project_ids: Vec::new(),
    }
}

fn capture(id: &str, project: &str, status: &str, file: Option<&str>) -> PacketCaptureRecord {
    PacketCaptureRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: "eth0 capture".to_string(),
        interface_name: "eth0".to_string(),
        bpf_filter: "tcp port 443".to_string(),
        probe_id: PROJECT_PROBE.to_string(),
        network_device_id: None,
        status: status.to_string(),
        packet_count: 150,
        file_id: file.map(str::to_string),
        stop_requested_at_ms: None,
    }
}

/// `CAPTURE`, completed, with its file `PCAP_FILE`; a running and a
/// pending capture; and `FOREIGN_CAPTURE`, completed, in `OTHER_PROJECT`.
fn seed_captures(fx: &Fixture) {
    fx.store
        .insert_file(pcap_file(PCAP_FILE, Some(PROJECT), "capture.pcap"));
    fx.store.insert_file(pcap_file(
        FOREIGN_PCAP_FILE,
        Some(OTHER_PROJECT),
        "theirs.pcap",
    ));
    fx.store
        .insert_packet_capture(capture(CAPTURE, PROJECT, "Completed", Some(PCAP_FILE)));
    fx.store
        .insert_packet_capture(capture(RUNNING_CAPTURE, PROJECT, "Running", None));
    fx.store
        .insert_packet_capture(capture(PENDING_CAPTURE, PROJECT, "Pending", None));
    fx.store.insert_packet_capture(capture(
        FOREIGN_CAPTURE,
        OTHER_PROJECT,
        "Completed",
        Some(FOREIGN_PCAP_FILE),
    ));
}

/// The probes each monitor runs on.
async fn probes_of(fx: &Fixture, monitor_ids: &[&str]) -> Res<Vec<Vec<String>>> {
    let mut out = Vec::new();
    for id in monitor_ids {
        out.push(stored_monitor(fx, id).await?.probe_ids);
    }
    Ok(out)
}

fn on_probes(record: MonitorRecord, probes: &[&str]) -> MonitorRecord {
    MonitorRecord {
        probe_ids: probes.iter().map(|p| p.to_string()).collect(),
        ..record
    }
}

async fn stored_capture(fx: &Fixture, id: &str) -> Res<PacketCaptureRecord> {
    fx.store
        .get_packet_capture(PROJECT, id)
        .await?
        .ok_or_else(|| "no such capture".into())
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
            "rootCause": null,
            "isOwnerNotified": false,
        })
    );

    let second = MonitorStatusTimelineEngine::record_status_change(
        &fx.state,
        RecordMonitorStatusInput {
            state_change_log: Some(json!({ "reason": "timeout" })),
            root_cause: Some("The request **timed out** after 30 seconds.".to_string()),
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
                "rootCause": null, "isOwnerNotified": false,
            },
            {
                "projectId": PROJECT, "monitorId": MONITOR, "monitorStatusId": OFFLINE,
                "isOperational": false, "isMonitoringOff": false,
                "startsAtMs": t0 + MINUTE, "endsAtMs": null,
                "stateChangeLog": { "reason": "timeout" },
                "rootCause": "The request **timed out** after 30 seconds.",
                "isOwnerNotified": false,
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
/// An event marks what the monitor's switch said; it does not turn it.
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
        (OPERATIONAL, false)
    );
    assert_eq!(
        timeline(&fx, MONITOR).await?[0].ends_at_ms,
        Some(t0 + MINUTE)
    );
    Ok(())
}

/// A check can have started before the monitor's latest event was written: its event follows that
/// one all the same. An event dated to a later day holds none back, and one that has ended says
/// nothing of the status the monitor has now.
#[tokio::test]
async fn an_event_follows_the_latest_one_whenever_its_check_started() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_monitor(monitor(MONITOR, PROJECT, "API", "API"));
    let t0 = fx.now_ms();
    let record = |status: &'static str, starts_at_ms: i64| {
        let input = change(status, status == OPERATIONAL, starts_at_ms);
        MonitorStatusTimelineEngine::record_status_change(&fx.state, input)
    };
    let latest = || async {
        let row = fx.store.latest_monitor_timeline_row(MONITOR).await?;
        Ok::<_, DomainError>(row.map(|row| (row.monitor_status_id, row.starts_at_ms)))
    };

    record(DEGRADED, t0).await?;
    record(OPERATIONAL, t0 - 1_000).await?;
    let written: Vec<_> = timeline(&fx, MONITOR)
        .await?
        .into_iter()
        .map(|row| (row.monitor_status_id, row.starts_at_ms, row.ends_at_ms))
        .collect();
    assert_eq!(
        written,
        [
            (DEGRADED.to_string(), t0, Some(t0 + 1)),
            (OPERATIONAL.to_string(), t0 + 1, None),
        ]
    );

    let tomorrow = t0 + 24 * 60 * MINUTE;
    record(OFFLINE, tomorrow).await?;
    record(OPERATIONAL, t0 + MINUTE).await?;
    assert_eq!(
        latest().await?,
        Some((OPERATIONAL.to_string(), t0 + MINUTE))
    );
    let mut rows = timeline(&fx, MONITOR).await?;
    let dated_ahead = rows.pop().ok_or("no event")?;
    assert_eq!(
        (dated_ahead.starts_at_ms, dated_ahead.ends_at_ms),
        (tomorrow, Some(tomorrow))
    );

    let last = rows.last_mut().ok_or("no event")?;
    last.ends_at_ms = Some(t0 + 2 * MINUTE);
    fx.store.save_monitor_timeline(MONITOR, rows).await?;
    fx.advance_ms(3 * MINUTE as u64);
    record(OPERATIONAL, t0 + 3 * MINUTE).await?;
    let again = record(OPERATIONAL, t0 + 4 * MINUTE).await;
    assert_eq!(
        bad_data(again)?,
        MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE
    );
    Ok(())
}

/// No event names a monitor that is not there, as Node's foreign key
/// refuses one.
#[tokio::test]
async fn a_status_change_of_a_monitor_that_is_not_there_is_refused() -> TestResult {
    let fx = Fixture::new()?;
    let refused = MonitorStatusTimelineEngine::record_status_change(
        &fx.state,
        change(DEGRADED, false, fx.now_ms()),
    )
    .await;
    assert_eq!(bad_data(refused)?, REFERS_TO_NOTHING_MESSAGE);
    assert!(timeline(&fx, MONITOR).await?.is_empty());
    assert!(fx.store.get_monitor(MONITOR).await?.is_none());
    Ok(())
}

/// A synthetic monitor's screenshots are dropped from the log stored with
/// the event, and the run says so; nothing else is touched.
#[tokio::test]
async fn a_status_change_stores_its_log_without_synthetic_screenshots() -> TestResult {
    let fx = Fixture::new()?;
    fx.store
        .insert_monitor(monitor(MONITOR, PROJECT, "API", "API"));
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

// ============================================================================
// MonitorAPI
// ============================================================================

/// The body the import's preview sends is handed to the AI converter as it
/// was sent, for an alert rule, and its answer is the route's.
#[tokio::test]
async fn a_project_principal_converts_a_query_with_ai() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/monitor/import/convert-query-with-ai";
    let reply = fx
        .post(uri)
        .by_member()
        .json(json!({
            "language": "Datadog",
            "query": "avg:system.cpu.user{*}",
            "variableNames": ["host"],
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "promQL": "avg:system.cpu.user{*}",
            "explanation": "The query as it was sent.",
        })
    );
    fx.post(uri)
        .by_owner()
        .raw(b"{not json")
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid JSON request body.");
    fx.post(uri)
        .by_owner()
        .json(json!(["up"]))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        );
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// Which monitors cover which recommendations is in `recommendation_coverage.rs`.
#[tokio::test]
async fn recommendation_coverage_needs_questions_and_somebody_of_the_project() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/monitor/recommendation-coverage";
    fx.post(uri)
        .by_owner()
        .json(json!({}))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Send questions as a list of the recommendations you are asking about.",
        );
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// `POST /api/monitor/kubernetes-warning-events-monitors` evaluates `Logs`
/// monitors' steps against `clusterIdentifier`, excludes disabled/non-matching
/// monitors, enforces label RBAC, and returns Node's `{ monitors: [{ _id, name }] }`
/// with `Cache-Control: no-store` (#16135).
#[tokio::test]
async fn kubernetes_warning_events_monitors_matches_logs_steps_and_enforces_label_rbac(
) -> TestResult {
    const ALLOWED_LABEL: &str = "6c000000-0000-4000-8000-000000000011";
    const DENIED_LABEL: &str = "6c000000-0000-4000-8000-000000000012";
    const DENIED_MONITOR: &str = "20000000-0000-4000-8000-000000000021";
    const DISABLED_MONITOR: &str = "20000000-0000-4000-8000-000000000022";
    const WRONG_CLUSTER_MONITOR: &str = "20000000-0000-4000-8000-000000000023";

    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let warning_steps = |cluster: &str, event_type: &str| {
        stored_steps(json!({
            "logMonitor": {
                "attributes": {
                    "resource.k8s.cluster.name": cluster,
                    "k8s.event.type": event_type,
                }
            }
        }))
    };

    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: warning_steps("prod-eu", "Warning"),
        label_ids: vec![ALLOWED_LABEL.to_string()],
        ..monitor(KUBERNETES_MONITOR, PROJECT, "Cluster events", "Logs")
    });
    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: warning_steps("prod-eu", "Warning"),
        label_ids: vec![DENIED_LABEL.to_string()],
        ..monitor(DENIED_MONITOR, PROJECT, "Secret cluster events", "Logs")
    });
    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: warning_steps("prod-eu", "Warning"),
        is_monitoring_off: true,
        ..monitor(DISABLED_MONITOR, PROJECT, "Disabled warnings", "Logs")
    });
    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: warning_steps("staging", "Warning"),
        ..monitor(WRONG_CLUSTER_MONITOR, PROJECT, "Staging warnings", "Logs")
    });
    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: warning_steps("prod-eu", "Warning"),
        ..monitor(FOREIGN_MONITOR, OTHER_PROJECT, "Their cluster", "Logs")
    });

    let uri = "/api/monitor/kubernetes-warning-events-monitors";
    // Label-restricted member only sees ALLOWED_LABEL, never DENIED_LABEL.
    fx.make_member_rows(vec![
        UserPermission::allow("ProjectMember").with_labels([ALLOWED_LABEL])
    ]);
    let reply = fx
        .post(uri)
        .by_member()
        .json(json!({ "clusterIdentifier": "prod-eu" }))
        .send()
        .await?;
    reply.assert_ok();
    assert!(
        reply
            .header("cache-control")
            .is_some_and(|v| v.contains("no-store")),
        "expected no-store cache-control header"
    );
    assert_eq!(
        reply.json,
        json!({
            "monitors": [{ "_id": KUBERNETES_MONITOR, "name": "Cluster events" }],
        })
    );

    // Invalid requests are refused with 400.
    for body in [
        json!({}),
        json!({ "clusterIdentifier": "" }),
        json!({ "clusterIdentifier": 42 }),
        json!({ "clusterIdentifier": "c".repeat(501) }),
    ] {
        let bad = fx.post(uri).by_member().json(body).send().await?;
        assert_eq!(bad.status, StatusCode::BAD_REQUEST, "body: {}", bad.json);
    }
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// `POST /api/monitor/host-service-monitors` matches `Host` and `Metrics`
/// (builder and PromQL) monitors, strips `monitorSteps`, includes `doubt` and
/// `currentMonitorStatus`, enforces label RBAC, and sets `Cache-Control: no-store` (#16135).
#[tokio::test]
async fn host_service_monitors_matches_host_and_metrics_steps_and_enforces_label_rbac() -> TestResult
{
    const ALLOWED_LABEL: &str = "6c000000-0000-4000-8000-000000000021";
    const DENIED_LABEL: &str = "6c000000-0000-4000-8000-000000000022";
    const HOST_ID: &str = "12433000-0000-4000-8000-0000000000a1";
    const PROMQL_MONITOR: &str = "20000000-0000-4000-8000-000000000031";
    const DENIED_MONITOR: &str = "20000000-0000-4000-8000-000000000032";
    const ARCHIVED_MONITOR: &str = "20000000-0000-4000-8000-000000000033";

    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let host_steps = stored_steps(json!({
        "hostMonitor": {
            "resourceId": { "_type": "ObjectID", "value": HOST_ID },
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricQueryData": {
                        "filterData": {
                            "metricName": "windows.service.status",
                            "attributes": { "name": "Spooler" }
                        }
                    }
                }]
            }
        }
    }));
    let promql_steps = stored_steps(json!({
        "metricMonitor": {
            "queryLanguage": "PromQL",
            "promQLQuery": r#"windows_service_status{name="Spooler", startup_mode="auto"} != 4"#
        }
    }));

    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: host_steps.clone(),
        label_ids: vec![ALLOWED_LABEL.to_string()],
        ..monitor(SERVER_MONITOR, PROJECT, "A Spooler host", "Host")
    });
    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: promql_steps,
        label_ids: vec![ALLOWED_LABEL.to_string()],
        ..monitor(PROMQL_MONITOR, PROJECT, "B Spooler promql", "Metrics")
    });
    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: host_steps.clone(),
        label_ids: vec![DENIED_LABEL.to_string()],
        ..monitor(DENIED_MONITOR, PROJECT, "C Secret Spooler", "Host")
    });
    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: host_steps,
        is_archived: true,
        label_ids: vec![ALLOWED_LABEL.to_string()],
        ..monitor(ARCHIVED_MONITOR, PROJECT, "D Archived Spooler", "Host")
    });

    let uri = "/api/monitor/host-service-monitors";
    fx.make_member_rows(vec![
        UserPermission::allow("ProjectMember").with_labels([ALLOWED_LABEL])
    ]);
    let reply = fx
        .post(uri)
        .by_member()
        .json(json!({
            "kind": "WindowsService",
            "serviceName": "Spooler",
            "hostId": HOST_ID,
            "hostIdentifier": "web-01",
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert!(
        reply
            .header("cache-control")
            .is_some_and(|v| v.contains("no-store")),
        "expected no-store cache-control header"
    );
    let matches = reply.json["matches"]
        .as_array()
        .ok_or("expected matches array")?;
    assert_eq!(
        matches.len(),
        2,
        "denied & archived monitors must be excluded"
    );
    assert_eq!(matches[0]["monitor"]["_id"], SERVER_MONITOR);
    assert_eq!(matches[0]["monitor"]["name"], "A Spooler host");
    assert_eq!(matches[0]["isForThisService"], true);
    assert!(matches[0].get("doubt").is_none());
    assert!(
        matches[0]["monitor"].get("monitorSteps").is_none(),
        "monitorSteps must be stripped"
    );
    assert_eq!(
        matches[0]["monitor"]["currentMonitorStatus"],
        json!({
            "_id": OPERATIONAL,
            "name": "Operational",
            "color": { "_type": "Color", "value": "#2ecc71" },
        })
    );

    assert_eq!(matches[1]["monitor"]["_id"], PROMQL_MONITOR);
    assert_eq!(matches[1]["isForThisService"], true);
    assert_eq!(
        matches[1]["doubt"],
        json!({ "uncertainLabels": ["startup_mode"] })
    );
    assert!(matches[1]["monitor"].get("monitorSteps").is_none());

    // Invalid requests are refused with 400.
    for body in [
        json!({}),
        json!({ "kind": "MacService", "serviceName": "Spooler", "hostId": HOST_ID, "hostIdentifier": "web-01" }),
        json!({ "kind": "WindowsService", "serviceName": "", "hostId": HOST_ID, "hostIdentifier": "web-01" }),
        json!({ "kind": "WindowsService", "serviceName": "Spooler", "hostId": "not-a-uuid", "hostIdentifier": "web-01" }),
        json!({ "kind": "WindowsService", "serviceName": "Spooler", "hostId": HOST_ID }),
    ] {
        let bad = fx.post(uri).by_member().json(body).send().await?;
        assert_eq!(bad.status, StatusCode::BAD_REQUEST, "body: {}", bad.json);
    }
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// These routes have what is wrong with a request in `error`, and what is wrong with who asks in
/// `message` (#17274).
#[tokio::test]
async fn a_refusal_is_in_the_field_a_client_reads_it_from() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    let zone = "timezone must be an IANA time zone name, for example Europe/London.";
    let of_monitor = format!("/api/monitor/uptime-summary/{MONITOR}?timezone=Not/A_Zone");
    let of_group = format!("/api/monitor-group/uptime-summary/{GROUP}?timezone=Not/A_Zone");
    let open_records = "/api/monitor/series-open-records";
    for (request, said) in [
        (fx.get(&of_monitor), zone),
        (fx.get(&of_group), zone),
        (
            fx.post(open_records).json(json!({ "kind": "Incident" })),
            "The request must name the monitor by its id.",
        ),
    ] {
        let reply = request.by_member().send().await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(reply.json, json!({ "error": said }));
    }
    for request in [
        fx.get(&of_monitor),
        fx.get(&of_group),
        fx.post(open_records).json(json!({ "kind": "Incident" })),
    ] {
        let reply = request.header("apikey", "no-key").send().await?;
        assert_eq!(reply.json, json!({ "message": "Invalid API Key" }));
    }
    Ok(())
}

/// Queries open incidents or alerts matching requested series fingerprints (`#14075`).
#[tokio::test]
async fn a_series_has_no_open_records() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/monitor/series-open-records";
    let reply = fx
        .post(uri)
        .by_member()
        .json(json!({
            "monitorId": MONITOR,
            "kind": "Incident",
            "fingerprints": ["fp-1"],
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "records": [] }));
    fx.post(uri)
        .by_member()
        .json(json!({}))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "The request must name the monitor by its id.",
        );
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// Lists latest probe check time and response time for requested monitors (`#14075`).
#[tokio::test]
async fn listing_telemetry_lists_the_projects_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let uri = "/api/monitor/list-telemetry";
    fx.post(uri)
        .by_member()
        .json(json!({}))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Send the monitors to read as monitorIds, a list of monitor IDs.",
        );
    let reply = fx
        .post(uri)
        .by_member()
        .json(json!({ "monitorIds": [MONITOR, SECOND_MONITOR] }))
        .send()
        .await?;
    reply.assert_ok();
    let monitors = reply.json["monitors"]
        .as_array()
        .ok_or("no monitors")?
        .clone();
    assert_eq!(
        monitors,
        [
            json!({ "monitorId": MONITOR, "lastCheckedAt": null, "responseTimeInMs": null }),
            json!({ "monitorId": SECOND_MONITOR, "lastCheckedAt": null, "responseTimeInMs": null }),
        ]
    );
    assert_needs_a_project_principal(&fx, Verb::Post, uri).await
}

/// `PROJECT` on `plan`, as the request is let in on it, with the payment
/// provider's `plan_id` and the active monitors its own plan includes as
/// Node's billing writes them.
async fn on_plan(
    fx: &Fixture,
    plan: Option<PlanType>,
    plan_id: Option<&str>,
    active_monitors_limit: Option<i64>,
) -> TestResult {
    fx.resolver.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: plan,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let limits = ProjectPlanLimits {
        payment_provider_plan_id: plan_id.map(ToString::to_string),
        active_monitors_limit,
    };
    fx.store.set_project_plan_limits(PROJECT, limits).await?;
    Ok(())
}

/// How many active monitors the project may have, and has (Node's
/// `ActiveMonitorLimit.getStatus`): no limit while billing is off or the
/// project's plan caps none; else the lower of what its own plan includes
/// and, on the Free plan, what the server gives it (its own plan's on a
/// tie), with every monitor of the project but the manual ones counted;
/// never kept by a cache.
#[tokio::test]
async fn the_active_monitor_limit_is_the_lower_of_the_plans_limits() -> TestResult {
    let uri = "/api/monitor/active-monitor-limit";
    let unlimited = json!({ "limit": null, "activeMonitors": null });
    let billing_off = Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    seed_monitors(&billing_off);
    let reply = billing_off.get(uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, unlimited);
    assert_eq!(
        [
            reply.header("cache-control"),
            reply.header("pragma"),
            reply.header("expires")
        ],
        [
            Some("no-store, no-cache, must-revalidate"),
            Some("no-cache"),
            Some("0")
        ]
    );

    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let limited = |limit: u64, kind: &str| json!({ "limit": { "limit": limit, "kind": kind }, "activeMonitors": 1 });
    let cases = [
        (PlanType::Enterprise, None, unlimited.clone()),
        (PlanType::Enterprise, Some(0), unlimited),
        (PlanType::Enterprise, Some(3), limited(3, "Plan")),
        (PlanType::Free, None, limited(10, "FreePlan")),
        (PlanType::Free, Some(4), limited(4, "Plan")),
        (PlanType::Free, Some(10), limited(10, "Plan")),
        (PlanType::Free, Some(11), limited(10, "FreePlan")),
    ];
    for (plan, own_limit, expected) in cases {
        on_plan(&fx, Some(plan), Some("price_of_the_plan"), own_limit).await?;
        let reply = fx.get(uri).by_member().send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, expected, "{plan:?} {own_limit:?}");
    }
    assert_needs_a_project_principal(&fx, Verb::Get, uri).await?;

    // A server can give the Free plan no active monitors at all.
    let none_free = Fixture::build(
        CoreDomainConfig {
            free_plan_active_monitor_limit: 0,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    seed_monitors(&none_free);
    on_plan(&none_free, Some(PlanType::Free), Some("price_free"), None).await?;
    let reply = none_free.get(uri).by_owner().send().await?;
    assert_eq!(
        reply.json,
        json!({ "limit": { "limit": 0, "kind": "FreePlan" }, "activeMonitors": 1 })
    );
    Ok(())
}

/// A project whose plan cannot be told is refused as Node's
/// `ProjectService.getCurrentPlan` refuses it: one with no plan yet, one on
/// a plan the server does not offer, and one no longer on the server.
#[tokio::test]
async fn the_active_monitor_limit_of_a_plan_that_cannot_be_told_is_refused() -> TestResult {
    let uri = "/api/monitor/active-monitor-limit";
    let fx = Fixture::new()?;
    for plan_id in [None, Some("")] {
        on_plan(&fx, Some(PlanType::Enterprise), plan_id, Some(3)).await?;
        let reply = fx.get(uri).by_member().send().await?;
        reply.assert_error(StatusCode::BAD_REQUEST, NO_PLAN_YET_MESSAGE);
    }
    on_plan(&fx, None, Some("price_retired"), None).await?;
    let reply = fx.get(uri).by_member().send().await?;
    reply.assert_error(StatusCode::BAD_REQUEST, PLAN_ID_INVALID_MESSAGE);

    let mut gone = ProjectRecord::new(PROJECT, "Acme");
    gone.is_deleted = true;
    fx.store.insert_project(gone);
    let reply = fx.get(uri).by_member().send().await?;
    reply.assert_error(StatusCode::BAD_REQUEST, &project_gone_message(PROJECT));
    Ok(())
}

/// A monitor of the caller's project is refreshed; any other id is refused with
/// Node's project-data authorization message (`#13942`).
#[tokio::test]
async fn a_monitor_of_the_project_is_refreshed() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let uri = format!("/api/monitor/refresh-status/{MONITOR}");
    let reply = fx.get(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "projectId": PROJECT, "monitorId": MONITOR, "refreshed": true })
    );
    for id in [FOREIGN_MONITOR, MISSING] {
        fx.get(&format!("/api/monitor/refresh-status/{id}"))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_THIS_PROJECTS);
    }
    fx.get("/api/monitor/refresh-status/nope")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid monitorId.");
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await
}

/// A server without OneUptime AI still refuses query conversion, while
/// `refresh-status` runs live via `StoreMonitorRefresher` and repairs drifted
/// `currentMonitorStatusId` from open `MonitorStatusTimeline` rows (`#14075`, `#14036`).
#[tokio::test]
async fn a_server_says_it_does_not_convert_queries_or_refresh_monitors_yet() -> TestResult {
    let fx = Fixture::on_server()?;
    seed_monitors(&fx);
    let convert = "/api/monitor/import/convert-query-with-ai";
    for body in [json!({}), json!({ "language": "PromQL", "query": "up" })] {
        fx.post(convert)
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                AI_QUERY_CONVERSION_NOT_SERVED_MESSAGE,
            );
    }
    for id in [FOREIGN_MONITOR, MISSING] {
        fx.get(&format!("/api/monitor/refresh-status/{id}"))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_THIS_PROJECTS);
    }
    // Seed a single open timeline row whose status differs from Monitor.currentMonitorStatusId.
    let t = fx.now_ms();
    fx.store
        .save_monitor_timeline(MONITOR, vec![event("r1", OFFLINE, false, t - MINUTE, None)])
        .await?;
    let reply = fx
        .get(&format!("/api/monitor/refresh-status/{MONITOR}"))
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    assert_eq!(
        stored_monitor(&fx, MONITOR)
            .await?
            .current_monitor_status_id,
        OFFLINE
    );
    fx.make_member(&["Viewer"]);
    fx.post(convert)
        .by_member()
        .json(json!({ "query": "up" }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Converting a query with OneUptime AI takes a role that can create monitors.",
        );
    Ok(())
}

/// 90-day bucketed uptime summary in an IANA timezone with 7d/30d/90d windows (`#14075`).
#[tokio::test]
async fn a_monitors_uptime_is_summed_over_a_window() -> TestResult {
    let fx = Fixture::new()?;
    // Midday: at the midnight the tests' clock starts at, today has no part to show yet.
    fx.advance_ms(12 * 60 * 60 * 1000);
    seed_monitors(&fx);
    let t = fx.now_ms();
    // Not operational at first: nothing has checked this monitor, and operational time counts from
    // the first check.
    fx.store
        .save_monitor_timeline(
            MONITOR,
            vec![
                event("e1", DEGRADED, false, t - 40 * DAY, Some(t - 15 * DAY)),
                event("e2", OFFLINE, false, t - 15 * DAY, None),
            ],
        )
        .await?;
    let uri = format!("/api/monitor/uptime-summary/{MONITOR}");
    let reply = fx.get(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["monitorId"], MONITOR);
    assert_eq!(reply.json["timezone"], "UTC");
    assert_eq!(reply.json["buckets"].as_array().map(Vec::len), Some(90));
    let windows = reply.json["windows"].as_array().ok_or("no windows")?;
    assert_eq!(windows.len(), 4);
    assert_eq!(windows[2]["key"], "30d");
    assert_eq!(windows[2]["coveredSeconds"], (30 * 86_400) as f64);
    let durations = windows[2]["statusDurations"]
        .as_array()
        .ok_or("no statusDurations")?;
    assert_eq!(durations.len(), 2);
    assert_eq!(
        reply.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );

    fx.get(&format!("{uri}?timezone=Not/A_Zone"))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "timezone must be an IANA time zone name, for example Europe/London.",
        );
    fx.get(&format!("{uri}?timezone=Europe/London"))
        .by_owner()
        .send()
        .await?
        .assert_ok();

    fx.get(&format!("/api/monitor/uptime-summary/{FOREIGN_MONITOR}"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_THIS_PROJECTS);
    fx.get("/api/monitor/uptime-summary/nope")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid monitorId.");
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await
}

/// Cloud resource suggestions match endpoints and return empty `{ suggestions: [] }`
/// for missing, foreign, or label-hidden monitors (`#14075`, `#13942`).
#[tokio::test]
async fn a_monitors_cloud_resource_suggestions_are_those_stored_on_it() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    fx.store.insert_monitor(MonitorRecord {
        suggested_cloud_resources: vec!["arn:aws:ec2:us-east-1:1:instance/i-1".to_string()],
        ..monitor(MONITOR, PROJECT, "API", "API")
    });
    let uri = format!("/api/monitor/cloud-resource-suggestions/{MONITOR}");
    let reply = fx.get(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json["suggestions"][0]["cloudResourceId"],
        "arn:aws:ec2:us-east-1:1:instance/i-1"
    );
    let foreign_reply = fx
        .get(&format!(
            "/api/monitor/cloud-resource-suggestions/{FOREIGN_MONITOR}"
        ))
        .by_owner()
        .send()
        .await?;
    foreign_reply.assert_ok();
    assert_eq!(foreign_reply.json, json!({ "suggestions": [] }));
    fx.get("/api/monitor/cloud-resource-suggestions/nope")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid monitorId.");
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await
}

// ============================================================================
// MonitorTemplateAPI
// ============================================================================

/// Syncing a template copies what it says of the requested fields to reachable linked monitors
/// (`#14075`). One that says nothing of them writes no monitor (#17360); an empty probe agreement
/// says that all probes must agree, and no labels that it has none (#20534).
#[tokio::test]
async fn a_template_is_synced_to_its_linked_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_templates(&fx);
    let uri = format!("/api/monitor-template/{TEMPLATE}/sync-to-linked-monitors");
    let says_nothing = json!({ "fields": ["monitorSteps", "monitoringInterval"] });
    let reply = fx.post(&uri).by_member().json(says_nothing).send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "totalLinkedMonitors": 1, "syncedMonitors": 0 })
    );
    fx.store.insert_monitor(MonitorRecord {
        minimum_probe_agreement: Some(1),
        label_ids: vec![Uuid::new_v4().to_string()],
        ..stored_monitor(&fx, MONITOR).await?
    });
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "totalLinkedMonitors": 1, "syncedMonitors": 1 })
    );
    let synced = stored_monitor(&fx, MONITOR).await?;
    assert_eq!(synced.minimum_probe_agreement, None);
    assert_eq!(synced.label_ids, Vec::<String>::new());
    let every_five_minutes = Some("*/5 * * * *".to_string());
    fx.store.insert_monitor_template(MonitorTemplateRecord {
        monitoring_interval: every_five_minutes.clone(),
        ..template(TEMPLATE, PROJECT, "HTTP", &[MONITOR])
    });
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "totalLinkedMonitors": 1, "syncedMonitors": 1 })
    );
    assert_eq!(
        stored_monitor(&fx, MONITOR).await?.monitoring_interval,
        every_five_minutes
    );
    assert_eq!(
        stored_template(&fx, TEMPLATE).await?.last_synced_at_ms,
        Some(fx.now_ms())
    );
    fx.advance_ms(5_000);
    fx.post(&uri).with_api_key().send().await?.assert_ok();
    assert_eq!(
        stored_template(&fx, TEMPLATE).await?.last_synced_at_ms,
        Some(fx.now_ms())
    );

    for id in [FOREIGN_TEMPLATE, MISSING] {
        fx.post(&format!(
            "/api/monitor-template/{id}/sync-to-linked-monitors"
        ))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            MONITOR_TEMPLATE_UNREACHABLE_MESSAGE,
        );
    }
    fx.post("/api/monitor-template/nope/sync-to-linked-monitors")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid monitorTemplateId.");
    assert_needs_a_writing_project_principal(&fx, Verb::Post, &uri).await
}

/// A template's page is told which linked monitors do otherwise than it says now, and a monitor's
/// pages whether it does (#16490). What a monitor watches is its own, and a sync that leaves it
/// that brings the rest.
#[tokio::test]
async fn a_template_is_compared_with_its_linked_monitors() -> TestResult {
    let step = |address: &str, timeout: u32| {
        let criteria = json!({ "monitorCriteriaInstanceArray": [] });
        stored_steps(json!({
            "id": "step", "monitorDestination": { "_type": "URL", "value": address },
            "requestTimeoutInMs": timeout,
            "monitorCriteria": { "_type": "MonitorCriteria", "value": criteria },
        }))
    };
    let fx = Fixture::new()?;
    seed_templates(&fx);
    fx.store.insert_monitor_template(MonitorTemplateRecord {
        monitor_type: "API".to_string(),
        monitor_steps: step("https://example.com", 5_000),
        ..template(TEMPLATE, PROJECT, "HTTP", &[MONITOR])
    });
    fx.store.insert_monitor(MonitorRecord {
        monitor_steps: step("https://api.example.com", 1_000),
        minimum_probe_agreement: Some(2),
        ..stored_monitor(&fx, MONITOR).await?
    });
    let of_all = format!("/api/monitor-template/{TEMPLATE}/differences");
    let of_one = format!("{of_all}/{MONITOR}");
    let named = json!({ "count": 1, "monitors": [{ "id": MONITOR, "name": "API" }] });
    let nothing = json!({ "count": 0, "monitors": [] });
    let sync = format!("/api/monitor-template/{TEMPLATE}/sync-to-monitor/{MONITOR}");
    let reads = |uri: &str| fx.get(uri).with_viewer_api_key().send();
    for (synced, criteria, interval) in [
        (None, true, true),
        (Some("minimumProbeAgreement"), true, false),
        (Some("monitorSteps"), false, false),
    ] {
        if let Some(field) = synced {
            let asked = json!({ "fields": [field], "keepOwnTargets": true });
            let reply = fx.post(&sync).by_member().json(asked).send().await?;
            reply.assert_ok();
        }
        let told = |differs: bool| if differs { &named } else { &nothing };
        assert_eq!(
            reads(&of_all).await?.json,
            json!({
                "linkedMonitors": 1, "criteria": told(criteria), "interval": told(interval),
            })
        );
        assert_eq!(
            reads(&of_one).await?.json,
            json!({ "criteria": criteria, "interval": interval })
        );
    }
    assert_eq!(
        stored_monitor(&fx, MONITOR).await?.monitor_steps,
        step("https://api.example.com", 5_000)
    );

    for (uri, message) in [
        (
            format!("/api/monitor-template/{MISSING}/differences"),
            MONITOR_TEMPLATE_UNREACHABLE_MESSAGE,
        ),
        (
            format!("{of_all}/{FOREIGN_MONITOR}"),
            MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE,
        ),
        (
            format!("{of_all}/{SECOND_MONITOR}"),
            "This monitor is not linked to this template.",
        ),
    ] {
        let reply = fx.get(&uri).by_owner().send().await?;
        reply.assert_error(StatusCode::BAD_REQUEST, message);
    }
    assert_needs_a_project_principal(&fx, Verb::Get, &of_all).await?;
    assert_needs_a_project_principal(&fx, Verb::Get, &of_one).await
}

/// Syncing one monitor verifies it is linked to the template and returns `{}` (`#14075`).
#[tokio::test]
async fn a_template_is_synced_to_one_monitor() -> TestResult {
    let fx = Fixture::new()?;
    seed_templates(&fx);
    let uri = format!("/api/monitor-template/{TEMPLATE}/sync-to-monitor/{MONITOR}");
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));

    let cases = [
        (
            format!("/api/monitor-template/nope/sync-to-monitor/{MONITOR}"),
            StatusCode::BAD_REQUEST,
            "Invalid monitorTemplateId.",
        ),
        (
            format!("/api/monitor-template/{TEMPLATE}/sync-to-monitor/nope"),
            StatusCode::BAD_REQUEST,
            "Invalid monitorId.",
        ),
        (
            format!("/api/monitor-template/{FOREIGN_TEMPLATE}/sync-to-monitor/{MONITOR}"),
            StatusCode::BAD_REQUEST,
            MONITOR_TEMPLATE_UNREACHABLE_MESSAGE,
        ),
        (
            format!("/api/monitor-template/{TEMPLATE}/sync-to-monitor/{FOREIGN_MONITOR}"),
            StatusCode::BAD_REQUEST,
            MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE,
        ),
        (
            format!("/api/monitor-template/{TEMPLATE}/sync-to-monitor/{SECOND_MONITOR}"),
            StatusCode::BAD_REQUEST,
            "This monitor is not linked to this template.",
        ),
    ];
    for (uri, status, message) in cases {
        fx.post(&uri)
            .by_owner()
            .send()
            .await?
            .assert_error(status, message);
    }
    assert_needs_a_writing_project_principal(&fx, Verb::Post, &uri).await
}

/// Linking enforces monitorType matching and returns `{ outcome, resolvedIncidentCount, resolvedAlertCount }`.
#[tokio::test]
async fn a_monitor_is_linked_to_a_template() -> TestResult {
    let fx = Fixture::new()?;
    seed_templates(&fx);
    // Align SECOND_MONITOR's type with TEMPLATE (API) so linking succeeds on Postgres too.
    fx.store.insert_monitor(MonitorRecord {
        is_monitoring_off: true,
        ..monitor(SECOND_MONITOR, PROJECT, "Old site", "API")
    });
    let uri = format!("/api/monitor-template/{TEMPLATE}/link-monitor/{SECOND_MONITOR}");
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "outcome": "changed", "resolvedIncidentCount": 0, "resolvedAlertCount": 0 })
    );
    assert_eq!(
        stored_monitor(&fx, SECOND_MONITOR)
            .await?
            .monitor_template_id
            .as_deref(),
        Some(TEMPLATE)
    );
    assert_eq!(
        stored_template(&fx, TEMPLATE).await?.linked_monitor_ids,
        [MONITOR, SECOND_MONITOR]
    );

    let again = format!(
        "/api/monitor-template/{TEMPLATE}/link-monitor/{}",
        MONITOR.to_ascii_uppercase()
    );
    let reply = fx.post(&again).with_api_key().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["outcome"], "unchanged");
    assert_eq!(
        stored_template(&fx, TEMPLATE).await?.linked_monitor_ids,
        [MONITOR, SECOND_MONITOR]
    );

    let cases = [
        (
            format!("/api/monitor-template/nope/link-monitor/{MONITOR}"),
            StatusCode::BAD_REQUEST,
            "Invalid monitorTemplateId.",
        ),
        (
            format!("/api/monitor-template/{TEMPLATE}/link-monitor/nope"),
            StatusCode::BAD_REQUEST,
            "Invalid monitorId.",
        ),
        (
            format!("/api/monitor-template/{FOREIGN_TEMPLATE}/link-monitor/{MONITOR}"),
            StatusCode::BAD_REQUEST,
            MONITOR_TEMPLATE_UNREACHABLE_MESSAGE,
        ),
        (
            format!("/api/monitor-template/{TEMPLATE}/link-monitor/{FOREIGN_MONITOR}"),
            StatusCode::BAD_REQUEST,
            MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE,
        ),
    ];
    for (uri, status, message) in cases {
        fx.post(&uri)
            .by_owner()
            .send()
            .await?
            .assert_error(status, message);
    }
    assert_needs_a_writing_project_principal(&fx, Verb::Post, &uri).await
}

/// Unlinking takes the template off the monitor and returns Node's outcome envelope.
#[tokio::test]
async fn a_monitor_is_unlinked_from_its_template() -> TestResult {
    let fx = Fixture::new()?;
    seed_templates(&fx);
    let uri = format!("/api/monitor-template/{TEMPLATE}/unlink-monitor/{MONITOR}");
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "outcome": "changed", "resolvedIncidentCount": 0, "resolvedAlertCount": 0 })
    );
    assert_eq!(
        stored_monitor(&fx, MONITOR).await?.monitor_template_id,
        None
    );
    assert!(stored_template(&fx, TEMPLATE)
        .await?
        .linked_monitor_ids
        .is_empty());

    let cases = [
        (
            format!("/api/monitor-template/nope/unlink-monitor/{MONITOR}"),
            StatusCode::BAD_REQUEST,
            "Invalid monitorTemplateId.",
        ),
        (
            format!("/api/monitor-template/{TEMPLATE}/unlink-monitor/nope"),
            StatusCode::BAD_REQUEST,
            "Invalid monitorId.",
        ),
        (
            format!("/api/monitor-template/{FOREIGN_TEMPLATE}/unlink-monitor/{MONITOR}"),
            StatusCode::BAD_REQUEST,
            MONITOR_TEMPLATE_UNREACHABLE_MESSAGE,
        ),
        (
            format!("/api/monitor-template/{TEMPLATE}/unlink-monitor/{FOREIGN_MONITOR}"),
            StatusCode::BAD_REQUEST,
            MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE,
        ),
    ];
    for (uri, status, message) in cases {
        fx.post(&uri)
            .by_owner()
            .send()
            .await?
            .assert_error(status, message);
    }
    assert_needs_a_writing_project_principal(&fx, Verb::Post, &uri).await
}

/// A monitor is unlinked only from the template it is linked to, as in
/// Node: unlinking it from another template, or unlinking a monitor linked
/// to none, is refused and leaves every link as it was.
#[tokio::test]
async fn a_monitor_is_unlinked_only_from_the_template_it_is_linked_to() -> TestResult {
    let fx = Fixture::new()?;
    seed_templates(&fx);
    for (template, monitor) in [(OTHER_TEMPLATE, MONITOR), (TEMPLATE, SECOND_MONITOR)] {
        fx.post(&format!(
            "/api/monitor-template/{template}/unlink-monitor/{monitor}"
        ))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "This monitor is not linked to this template.",
        );
    }
    assert_eq!(
        stored_monitor(&fx, MONITOR).await?.monitor_template_id,
        Some(TEMPLATE.to_string())
    );
    assert_eq!(
        stored_monitor(&fx, SECOND_MONITOR)
            .await?
            .monitor_template_id,
        None
    );
    assert_eq!(
        stored_template(&fx, TEMPLATE).await?.linked_monitor_ids,
        [MONITOR]
    );
    Ok(())
}

// ============================================================================
// MonitorTemplateChangeAPI
// ============================================================================

/// A change starts `Queued` with lowercase `settings.kind` over the linked monitors,
/// and enforces `deleteTemplateWhenDone` and `autoImportRuleId` permissions (`#14075`, `#13942`).
#[tokio::test]
async fn a_template_change_starts_over_the_linked_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_templates(&fx);
    let uri = "/api/monitor-template-change/start";
    let reply = fx
        .post(uri)
        .by_member()
        .json(json!({
            "monitorTemplateId": TEMPLATE.to_ascii_uppercase(),
            "allLinkedToTemplate": true,
        }))
        .send()
        .await?;
    reply.assert_ok();
    let id = reply.json["change"]["id"]
        .as_str()
        .ok_or("no change id")?
        .to_string();
    assert_eq!(reply.json["change"]["status"], "Queued");
    assert_eq!(reply.json["change"]["monitorTemplateId"], TEMPLATE);
    assert_eq!(reply.json["change"]["settings"]["kind"], "link");
    assert_eq!(reply.json["change"]["progress"]["total"], 1);
    let stored = stored_template_change(&fx, &id).await?;
    assert_eq!(stored.status, "Queued");
    assert_eq!(stored.settings.kind, "link");
    assert_eq!(stored.target_monitor_ids, vec![MONITOR]);

    // Issue #21675: without `allLinkedToTemplate: true`, missing, null, or non-list `monitorIds`
    // must be refused instead of silently applying the change to every monitor linked to the
    // template.
    for body in [
        json!({ "monitorTemplateId": TEMPLATE }),
        json!({
            "monitorTemplateId": TEMPLATE,
            "settings": { "kind": "unlink", "clearTemplateSettings": true },
        }),
        json!({
            "monitorTemplateId": TEMPLATE,
            "monitorIds": null,
            "settings": { "kind": "unlink", "clearTemplateSettings": true },
        }),
        json!({
            "monitorTemplateId": TEMPLATE,
            "monitorIds": MONITOR,
            "settings": { "kind": "unlink", "clearTemplateSettings": true },
        }),
        json!({
            "monitorTemplateId": TEMPLATE,
            "allLinkedToTemplate": false,
            "settings": { "kind": "unlink", "clearTemplateSettings": true },
        }),
        json!({
            "monitorTemplateId": TEMPLATE,
            "monitorIds": [],
            "settings": { "kind": "unlink", "clearTemplateSettings": true },
        }),
    ] {
        fx.post(uri)
            .by_member()
            .json(body)
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                "Select the monitors to change, then try again.",
            );
    }

    // Explicit `monitorIds` list still succeeds.
    let explicit = fx
        .post(uri)
        .by_member()
        .json(json!({
            "monitorTemplateId": TEMPLATE,
            "monitorIds": [MONITOR],
            "settings": { "kind": "unlink", "clearTemplateSettings": true },
        }))
        .send()
        .await?;
    explicit.assert_ok();
    assert_eq!(explicit.json["change"]["progress"]["total"], 1);

    // deleteTemplateWhenDone requires Delete on MonitorTemplate (`#13942`).
    fx.make_member(&[
        "EditProjectMonitor",
        "ReadProjectMonitor",
        "ReadMonitorTemplate",
    ]);
    fx.post(uri)
        .by_member()
        .json(json!({
            "monitorTemplateId": TEMPLATE,
            "settings": { "kind": "unlink", "deleteTemplateWhenDone": true },
        }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE,
        );
    // Moving an auto-import rule's monitors requires NetworkDeviceAutoImportRule update (`#13942`).
    fx.post(uri)
        .by_member()
        .json(json!({
            "monitorTemplateId": TEMPLATE,
            "autoImportRuleId": RULE,
            "settings": { "kind": "link" },
        }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            MOVE_AUTO_IMPORT_RULE_REFUSED_MESSAGE,
        );

    for (body, status, message) in [
        (
            json!({}),
            StatusCode::BAD_REQUEST,
            "Pick the template to link the monitors to, then try again.",
        ),
        (
            json!({ "monitorTemplateId": "nope" }),
            StatusCode::BAD_REQUEST,
            "Invalid monitorTemplateId.",
        ),
        (
            json!({ "monitorTemplateId": FOREIGN_TEMPLATE }),
            StatusCode::BAD_REQUEST,
            MONITOR_TEMPLATE_UNREACHABLE_MESSAGE,
        ),
    ] {
        fx.post(uri)
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(status, message);
    }
    fx.post(uri)
        .by_owner()
        .raw(b"[")
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid JSON request body.");
    assert_needs_a_writing_project_principal(&fx, Verb::Post, uri).await
}

#[tokio::test]
async fn a_template_change_of_the_project_is_read() -> TestResult {
    let fx = Fixture::new()?;
    seed_template_changes(&fx).await?;
    let uri = format!("/api/monitor-template-change/change/{CHANGE}");
    let reply = fx.get(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["change"]["id"], CHANGE);
    assert_eq!(reply.json["change"]["monitorTemplateId"], TEMPLATE);
    assert_eq!(reply.json["change"]["status"], "Running");
    assert_eq!(reply.json["change"]["settings"]["kind"], "link");
    assert_eq!(reply.json["change"]["progress"]["total"], 1);
    for id in [FOREIGN_CHANGE, MISSING] {
        fx.get(&format!("/api/monitor-template-change/change/{id}"))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE);
    }
    fx.get("/api/monitor-template-change/change/nope")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE);
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await
}

/// The running changes of one template, or of the whole project.
#[tokio::test]
async fn the_running_template_changes_are_listed() -> TestResult {
    let fx = Fixture::new()?;
    seed_template_changes(&fx).await?;
    let uri = format!("/api/monitor-template-change/template/{TEMPLATE}/active");
    let reply = fx.get(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(ids_of(&reply.json["changes"])?, [CHANGE]);
    assert_eq!(reply.json["changes"][0]["status"], "Running");
    fx.get("/api/monitor-template-change/template/nope/active")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid monitorTemplateId.");
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await?;

    let uri = "/api/monitor-template-change/project/active";
    let reply = fx.get(uri).by_owner().send().await?;
    reply.assert_ok();
    let mut ids = ids_of(&reply.json["changes"])?;
    ids.sort();
    assert_eq!(ids, [CHANGE, OTHER_TEMPLATES_CHANGE]);
    assert_needs_a_project_principal(&fx, Verb::Get, uri).await
}

/// Auto-import rule move preview returns Node's `{ count, monitorTemplateId, monitorTemplateName, monitorType, isMoveRunning }` (`#14075`).
#[tokio::test]
async fn an_auto_import_rules_monitors_are_the_projects_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_templates(&fx);
    fx.store.insert_auto_import_rule(AutoImportRuleRecord {
        id: RULE.to_string(),
        project_id: PROJECT.to_string(),
        name: "Core routers".to_string(),
        is_exclusion: false,
        monitor_template_id: Some(TEMPLATE.to_string()),
        monitor_template_name: Some("HTTP".to_string()),
        monitor_type: Some("API".to_string()),
        monitor_ids: vec![MONITOR.to_string()],
    });
    let uri = format!("/api/monitor-template-change/auto-import-rule/{RULE}/monitors");
    let reply = fx.get(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["monitorTemplateId"], TEMPLATE);
    assert_eq!(reply.json["isMoveRunning"], false);
    assert!(reply.json["count"].is_u64());
    fx.get("/api/monitor-template-change/auto-import-rule/nope/monitors")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE);
    fx.get(&format!(
        "/api/monitor-template-change/auto-import-rule/{MISSING}/monitors"
    ))
    .by_owner()
    .send()
    .await?
    .assert_error(StatusCode::BAD_REQUEST, AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE);
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await
}

/// Stopping a `Queued` change transitions it to `Stopped` with `notReached` lines,
/// stopping a `Running` change sets `isStopRequested: true`, and retrying a stopped
/// change creates a new `Queued` row for the retryable monitors (`#14075`).
#[tokio::test]
async fn a_template_change_is_stopped_and_retried() -> TestResult {
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    seed_template_changes(&fx).await?;
    // Stopping a Running change sets isStopRequested without force-ending it.
    let stop_running = format!("/api/monitor-template-change/change/{CHANGE}/stop");
    let reply = fx.post(&stop_running).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["change"]["status"], "Running");
    assert_eq!(reply.json["change"]["isStopRequested"], true);
    // Retrying an active change is refused.
    fx.post(&format!(
        "/api/monitor-template-change/change/{CHANGE}/retry"
    ))
    .by_owner()
    .send()
    .await?
    .assert_error(
        StatusCode::BAD_REQUEST,
        "This change is still running. Wait for it to finish, or stop it, then retry what it left.",
    );

    // Stopping a Queued change marks it Stopped with notReached lines, and retry spawns a new Queued row.
    const QUEUED_CHANGE: &str = "24000000-0000-4000-8000-000000000005";
    fx.store
        .upsert_monitor_template_change(template_change(QUEUED_CHANGE, PROJECT, TEMPLATE, "Queued"))
        .await?;
    let stop = format!("/api/monitor-template-change/change/{QUEUED_CHANGE}/stop");
    let reply = fx.post(&stop).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["change"]["status"], "Stopped");
    assert_eq!(reply.json["change"]["retryableCount"], 1);
    assert_eq!(
        stored_template_change(&fx, QUEUED_CHANGE).await?.status,
        "Stopped"
    );

    let retry = format!("/api/monitor-template-change/change/{QUEUED_CHANGE}/retry");
    let reply = fx.post(&retry).by_owner().send().await?;
    reply.assert_ok();
    let new_id = reply.json["change"]["id"]
        .as_str()
        .ok_or("no retried change id")?
        .to_string();
    assert_ne!(new_id, QUEUED_CHANGE);
    assert_eq!(reply.json["change"]["status"], "Queued");
    assert_eq!(reply.json["change"]["progress"]["total"], 1);
    let saved = stored_template_change(&fx, &new_id).await?;
    assert_eq!(saved.status, "Queued");
    assert_eq!(saved.retry_of_change_id.as_deref(), Some(QUEUED_CHANGE));

    for action in ["stop", "retry"] {
        for id in [FOREIGN_CHANGE, MISSING] {
            fx.post(&format!(
                "/api/monitor-template-change/change/{id}/{action}"
            ))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE);
        }
        fx.post(&format!(
            "/api/monitor-template-change/change/nope/{action}"
        ))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE);
    }
    assert_needs_a_writing_project_principal(&fx, Verb::Post, &stop).await?;
    assert_needs_a_writing_project_principal(&fx, Verb::Post, &retry).await
}

// ============================================================================
// MonitorGroupAPI
// ============================================================================

/// A group's current status is the highest-priority status among its active (non-frozen)
/// monitors, returning the full `MonitorStatus` object directly (`#14075`).
#[tokio::test]
async fn a_groups_current_status_is_its_first_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    fx.store.insert_monitor(MonitorRecord {
        current_monitor_status_id: DEGRADED.to_string(),
        ..monitor(MONITOR, PROJECT, "API", "API")
    });
    // SECOND_MONITOR has monitoring off (frozen), so its Offline status is excluded.
    fx.store.insert_monitor(MonitorRecord {
        current_monitor_status_id: OFFLINE.to_string(),
        is_monitoring_off: true,
        ..monitor(SECOND_MONITOR, PROJECT, "Old site", "Manual")
    });
    let uri = format!("/api/monitor-group/current-status/{GROUP}");
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "_id": DEGRADED,
            "name": "Degraded",
            "color": { "_type": "Color", "value": "#f1c40f" },
            "priority": 2,
            "isOperationalState": false,
            "isOfflineState": false,
        })
    );
    let reply = fx
        .post(&format!("/api/monitor-group/current-status/{EMPTY_GROUP}"))
        .with_api_key()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["_id"], OPERATIONAL);
    assert_eq!(reply.json["isOperationalState"], true);
    assert_names_a_group_of_the_project(&fx, Verb::Post, "current-status").await?;
    assert_needs_a_project_principal(&fx, Verb::Post, &uri).await
}

/// The status events of the group's monitors in the last 90 days, oldest first, as the API lists
/// status events, in `{ data, count, skip, limit }` (`#14075`).
#[tokio::test]
async fn a_groups_timeline_merges_its_monitors_events() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    let t0 = fx.now_ms() - DAY;
    let long_ago = Some(t0 - 100 * DAY);
    fx.store
        .save_monitor_timeline(
            MONITOR,
            vec![
                event("m0", OFFLINE, false, t0 - 120 * DAY, long_ago),
                event("m1", OPERATIONAL, true, t0, Some(t0 + 2 * MINUTE)),
                event("m2", OFFLINE, false, t0 + 2 * MINUTE, None),
            ],
        )
        .await?;
    fx.store
        .save_monitor_timeline(
            SECOND_MONITOR,
            vec![MonitorStatusTimelineRow {
                monitor_id: SECOND_MONITOR.to_string(),
                ..event("s1", DEGRADED, false, t0 + MINUTE, None)
            }],
        )
        .await?;
    fx.store
        .save_monitor_timeline(FOREIGN_MONITOR, vec![event("f1", OFFLINE, false, t0, None)])
        .await?;
    let uri = format!("/api/monitor-group/timeline/{GROUP}");
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["count"], 3);
    assert_eq!(reply.json["skip"], 0);
    let events = reply.json["data"].as_array().ok_or("no events")?;
    let ids: Vec<&Value> = events.iter().map(|event| &event["_id"]).collect();
    assert_eq!(ids, [&event_id("m1"), &event_id("s1"), &event_id("m2")]);
    let began = chrono::DateTime::from_timestamp_millis(t0 + MINUTE).ok_or("no such time")?;
    let began = began.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    assert_eq!(
        events[1]["startsAt"],
        json!({ "_type": "DateTime", "value": began })
    );
    assert_eq!(events[1]["endsAt"], Value::Null);
    assert_eq!(
        events[1]["monitorId"],
        json!({ "_type": "ObjectID", "value": SECOND_MONITOR })
    );
    assert_eq!(
        events[1]["monitorStatus"],
        json!({
            "_id": DEGRADED,
            "name": "Degraded",
            "color": { "_type": "Color", "value": "#f1c40f" },
            "isOperationalState": false,
            "priority": 2,
        })
    );
    assert_names_a_group_of_the_project(&fx, Verb::Post, "timeline").await?;
    assert_needs_a_project_principal(&fx, Verb::Post, &uri).await
}

/// How many of the group's monitors exist and how many have monitoring off (`#14075`).
#[tokio::test]
async fn a_groups_monitoring_summary_counts_monitors_on_and_off() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    let uri = format!("/api/monitor-group/monitoring-summary/{GROUP}");
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "monitorCount": 2, "monitoringOffCount": 1 })
    );
    assert_names_a_group_of_the_project(&fx, Verb::Post, "monitoring-summary").await?;
    assert_needs_a_project_principal(&fx, Verb::Post, &uri).await
}

/// A monitor that a group lists more than once is one monitor of it, in what the group says of its
/// monitors and in how many it turns off.
#[tokio::test]
async fn a_monitor_listed_more_than_once_counts_once() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    let listed = [MONITOR, SECOND_MONITOR, MONITOR, MONITOR];
    fx.store
        .insert_monitor_group(group(GROUP, PROJECT, &listed));
    let began = fx.now_ms() - DAY;
    fx.store
        .save_monitor_timeline(MONITOR, vec![event("m1", OPERATIONAL, true, began, None)])
        .await?;
    let ask = |route: &str| {
        fx.post(&format!("/api/monitor-group/{route}/{GROUP}"))
            .by_member()
    };
    let summary = ask("monitoring-summary").send().await?;
    assert_eq!(
        summary.json,
        json!({ "monitorCount": 2, "monitoringOffCount": 1 })
    );
    assert_eq!(ask("timeline").send().await?.json["count"], 1);
    let turned_off = ask("turn-monitoring-off").send().await?;
    assert_eq!(
        turned_off.json,
        json!({ "monitorCount": 2, "monitoringOffCount": 2, "changedCount": 1 })
    );
    Ok(())
}

/// A group is in the worst status of its monitors, over the last 90 days of an IANA time zone
/// (`#14075`): of two outages at the same time one counts, and time with monitoring off none.
#[tokio::test]
async fn a_groups_uptime_is_that_of_its_worst_monitor() -> TestResult {
    let fx = Fixture::new()?;
    // Midday: at the midnight the tests' clock starts at, today has no part to show yet.
    fx.advance_ms(12 * 60 * 60 * 1000);
    seed_groups(&fx);
    let t = fx.now_ms();
    fx.store
        .save_monitor_timeline(
            MONITOR,
            vec![
                event("m1", OPERATIONAL, true, t - 40 * DAY, Some(t - 15 * DAY)),
                event("m2", OFFLINE, false, t - 15 * DAY, None),
            ],
        )
        .await?;
    let of_second = |row: MonitorStatusTimelineRow| MonitorStatusTimelineRow {
        monitor_id: SECOND_MONITOR.to_string(),
        ..row
    };
    let up = event("s1", OPERATIONAL, true, t - 50 * DAY, Some(t - 20 * DAY));
    let down = event("s2", OFFLINE, false, t - 20 * DAY, Some(t - 10 * DAY));
    let off = MonitorStatusTimelineRow {
        is_monitoring_off: true,
        ..event("s3", OFFLINE, false, t - 10 * DAY, None)
    };
    fx.store
        .save_monitor_timeline(
            SECOND_MONITOR,
            vec![of_second(up), of_second(down), of_second(off)],
        )
        .await?;
    let uri = format!("/api/monitor-group/uptime-summary/{GROUP}");
    let reply = fx.get(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["monitorGroupId"], GROUP);
    assert_eq!(reply.json["timezone"], "UTC");
    assert_eq!(reply.json["buckets"].as_array().map(Vec::len), Some(90));
    assert_eq!(reply.json["coveredSeconds"], 50.0 * 86_400.0);
    assert_eq!(reply.json["downtimeSeconds"], 20.0 * 86_400.0);

    fx.get(&format!("{uri}?timezone=Bad/Zone"))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "timezone must be an IANA time zone name, for example Europe/London.",
        );
    let reply = fx
        .get(&format!("/api/monitor-group/uptime-summary/{EMPTY_GROUP}"))
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["monitorGroupId"], EMPTY_GROUP);
    assert_eq!(reply.json["coveredSeconds"], 0.0);
    assert_eq!(reply.json["downtimeSeconds"], 0.0);
    assert_names_a_group_of_the_project(&fx, Verb::Get, "uptime-summary").await?;
    assert_needs_a_project_principal(&fx, Verb::Get, &uri).await
}

/// Turning monitoring off marks it on the timeline of each of the group's
/// monitors that was on, with the status it had; the others are left.
#[tokio::test]
async fn turning_a_groups_monitoring_off_marks_each_monitor_that_was_on() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    let t0 = fx.now_ms();
    MonitorStatusTimelineEngine::record_status_change(&fx.state, change(OPERATIONAL, true, t0))
        .await?;
    fx.advance_ms(MINUTE as u64);

    let uri = format!("/api/monitor-group/turn-monitoring-off/{GROUP}");
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "monitorCount": 2, "monitoringOffCount": 2, "changedCount": 1 })
    );
    let member_turned_off = format!(
        "[Milo Member](http://localhost/dashboard/{PROJECT}/users/{MEMBER}) turned off monitoring. Nothing checks the monitor until it is turned back on, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out."
    );
    assert_eq!(
        without_ids(timeline(&fx, MONITOR).await?)?,
        json!([
            {
                "projectId": PROJECT, "monitorId": MONITOR, "monitorStatusId": OPERATIONAL,
                "isOperational": true, "isMonitoringOff": false,
                "startsAtMs": t0, "endsAtMs": t0 + MINUTE, "stateChangeLog": null,
                "rootCause": null, "isOwnerNotified": false,
            },
            {
                "projectId": PROJECT, "monitorId": MONITOR, "monitorStatusId": OPERATIONAL,
                "isOperational": true, "isMonitoringOff": true,
                "startsAtMs": t0 + MINUTE, "endsAtMs": null, "stateChangeLog": null,
                "rootCause": member_turned_off, "isOwnerNotified": true,
            },
        ])
    );
    assert!(stored_monitor(&fx, MONITOR).await?.is_monitoring_off);
    assert!(timeline(&fx, SECOND_MONITOR).await?.is_empty());

    let reply = fx.post(&uri).with_api_key().send().await?;
    assert_eq!(reply.json["changedCount"], 0);
    assert_eq!(timeline(&fx, MONITOR).await?.len(), 2);

    // Turning monitoring back on via an API key (no acting user) records the unattributed root cause.
    fx.advance_ms(MINUTE as u64);
    let reply = fx
        .post(&format!("/api/monitor-group/turn-monitoring-on/{GROUP}"))
        .with_api_key()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        timeline(&fx, MONITOR)
            .await?
            .last()
            .and_then(|r| r.root_cause.as_deref()),
        Some(TURNED_ON)
    );
    // Turning it off via an API key records the unattributed turned-off root cause.
    fx.advance_ms(MINUTE as u64);
    fx.post(&uri).with_api_key().send().await?.assert_ok();
    assert_eq!(
        timeline(&fx, MONITOR)
            .await?
            .last()
            .and_then(|r| r.root_cause.as_deref()),
        Some(TURNED_OFF)
    );

    assert_names_a_group_of_the_project(&fx, Verb::Post, "turn-monitoring-off").await?;
    assert_needs_a_writing_project_principal(&fx, Verb::Post, &uri).await?;
    assert_names_a_group_of_the_project(&fx, Verb::Post, "turn-monitoring-on").await?;
    assert_needs_a_writing_project_principal(
        &fx,
        Verb::Post,
        &format!("/api/monitor-group/turn-monitoring-on/{GROUP}"),
    )
    .await
}

/// Switching a group's monitoring carries each monitor's latest status on,
/// as in Node: a monitor offline when its monitoring was turned off is
/// offline still when it is turned back on, and the events say why, with
/// nobody told of a status change, as none happened. A monitor with no
/// status event yet, or whose latest event says so already, only has its
/// switch turned.
#[tokio::test]
async fn switching_a_groups_monitoring_carries_each_monitors_latest_status_on() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    fx.store
        .insert_monitor(monitor(SERVER_MONITOR, PROJECT, "Host", "Server"));
    fx.store.insert_monitor_group(group(
        GROUP,
        PROJECT,
        &[MONITOR, SECOND_MONITOR, SERVER_MONITOR],
    ));
    let t0 = fx.now_ms();
    MonitorStatusTimelineEngine::record_status_change(&fx.state, change(OFFLINE, false, t0))
        .await?;
    // Its switch says off; its latest event, that it is on.
    MonitorStatusTimelineEngine::record_status_change(
        &fx.state,
        RecordMonitorStatusInput {
            monitor_id: SERVER_MONITOR.to_string(),
            ..change(OPERATIONAL, true, t0)
        },
    )
    .await?;
    fx.store.insert_monitor(MonitorRecord {
        is_monitoring_off: true,
        ..monitor(SERVER_MONITOR, PROJECT, "Host", "Server")
    });

    let switch = |on_or_off: &str| {
        fx.post(&format!(
            "/api/monitor-group/turn-monitoring-{on_or_off}/{GROUP}"
        ))
        .by_member()
        .send()
    };
    fx.advance_ms(MINUTE as u64);
    switch("off").await?.assert_ok();
    fx.advance_ms(MINUTE as u64);
    let reply = switch("on").await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "monitorCount": 3, "monitoringOffCount": 0, "changedCount": 3 })
    );
    let offline = |is_monitoring_off: bool, starts: i64, ends: Option<i64>, why: Option<&str>| {
        json!({
            "projectId": PROJECT, "monitorId": MONITOR, "monitorStatusId": OFFLINE,
            "isOperational": false, "isMonitoringOff": is_monitoring_off,
            "startsAtMs": starts, "endsAtMs": ends, "stateChangeLog": null,
            "rootCause": why, "isOwnerNotified": why.is_some(),
        })
    };
    let member_turned_off = format!(
        "[Milo Member](http://localhost/dashboard/{PROJECT}/users/{MEMBER}) turned off monitoring. Nothing checks the monitor until it is turned back on, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out."
    );
    let member_turned_on = format!(
        "[Milo Member](http://localhost/dashboard/{PROJECT}/users/{MEMBER}) turned monitoring back on. Uptime, status pages and SLOs count the monitor's time again from here."
    );
    assert_eq!(
        without_ids(timeline(&fx, MONITOR).await?)?,
        json!([
            offline(false, t0, Some(t0 + MINUTE), None),
            offline(
                true,
                t0 + MINUTE,
                Some(t0 + 2 * MINUTE),
                Some(member_turned_off.as_str())
            ),
            offline(
                false,
                t0 + 2 * MINUTE,
                None,
                Some(member_turned_on.as_str())
            ),
        ])
    );
    let monitor_now = stored_monitor(&fx, MONITOR).await?;
    assert_eq!(
        (
            monitor_now.current_monitor_status_id.as_str(),
            monitor_now.is_monitoring_off
        ),
        (OFFLINE, false)
    );
    assert!(timeline(&fx, SECOND_MONITOR).await?.is_empty());
    assert!(!stored_monitor(&fx, SECOND_MONITOR).await?.is_monitoring_off);
    assert_eq!(timeline(&fx, SERVER_MONITOR).await?.len(), 1);
    assert!(!stored_monitor(&fx, SERVER_MONITOR).await?.is_monitoring_off);

    switch("off").await?.assert_ok();
    assert!(timeline(&fx, SECOND_MONITOR).await?.is_empty());
    assert!(stored_monitor(&fx, SECOND_MONITOR).await?.is_monitoring_off);
    Ok(())
}

/// A monitor status is looked up in its project, as Node's evaluator reads
/// one: whether a monitor in it is up, with its name, colour and priority,
/// named in any letter case. A status of another project, or none, is not
/// found.
#[tokio::test]
async fn a_monitor_status_is_looked_up_in_its_project() -> TestResult {
    const DEGRADED: &str = "5c000000-0000-4000-8000-00000000000d";
    let fx = Fixture::new()?;
    seed_monitors(&fx);
    let degraded = MonitorStatusRecord {
        id: DEGRADED.to_string(),
        project_id: PROJECT.to_string(),
        name: "Degraded".to_string(),
        color: "#f1c40f".to_string(),
        is_operational_state: false,
        is_offline_state: false,
        priority: 2,
    };
    fx.store.insert_monitor_status(degraded.clone());
    let store = &fx.state.store;
    assert_eq!(
        store
            .get_monitor_status(&PROJECT.to_uppercase(), &DEGRADED.to_uppercase())
            .await?,
        Some(degraded)
    );
    assert_eq!(
        store.get_monitor_status(OTHER_PROJECT, DEGRADED).await?,
        None
    );
    assert_eq!(store.get_monitor_status(PROJECT, MISSING).await?, None);
    assert_eq!(store.get_monitor_status(PROJECT, "nope").await?, None);
    Ok(())
}

// ============================================================================
// ProbeAPI
// ============================================================================

/// Not ported from Node yet: the global probes, with their name and
/// Global probes are listed in Node's shape (`_id`, pagination, allowlists) for
/// anyone signed in (#14074).
#[tokio::test]
async fn anyone_signed_in_lists_the_global_probes() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    let uri = "/api/probe/global-probes";
    for caller in [
        fx.post(uri).bearer(&fx.outsider),
        fx.post(uri).with_api_key(),
    ] {
        let reply = caller.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json["count"], 2);
        assert_eq!(reply.json["skip"], 0);
        assert_eq!(reply.json["limit"], 10);
        let mut data = reply.json["data"].as_array().ok_or("no data")?.clone();
        data.sort_by_key(|p| p["_id"].to_string());
        assert_eq!(data.len(), 2);
        assert_eq!(data[0]["_id"], GLOBAL_PROBE);
        assert_eq!(data[0]["name"], "US East");
        assert_eq!(data[0]["connectionStatus"], "Connected");
        assert_eq!(data[1]["_id"], OTHER_GLOBAL_PROBE);
        assert_eq!(data[1]["name"], "EU West");
        assert_eq!(data[1]["connectionStatus"], "Disconnected");
    }
    fx.post(uri)
        .bearer(&fx.outsider)
        .json(json!({ "query": { "key": "secret" } }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Global probes cannot be filtered on key.",
        );
    fx.post(uri).send().await?.assert_error(
        StatusCode::UNAUTHORIZED,
        "Authentication required. Please sign in to access this resource.",
    );
    Ok(())
}

/// `/probe/work-status` reads `"probe-scheduling-metrics"` from Valkey/cache
/// for any signed-in caller (no project required) and answers `{ isKnown, refusedSince }` (#14074).
/// Views that can be read are known, none of them refusing included: only a cache that cannot
/// be read leaves it unknown (`ProbeSchedulingFleetMetrics.readWorkRefusals`).
#[tokio::test]
async fn work_status_reports_scheduling_metrics_from_cache() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    let uri = "/api/probe/work-status";
    let reply = fx.get(uri).bearer(&fx.outsider).send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "isKnown": true, "refusedSince": null }));
    fx.get(uri).send().await?.assert_error(
        StatusCode::UNAUTHORIZED,
        "Authentication required. Please sign in to access this resource.",
    );
    Ok(())
}

/// A global probe's recent problems are a master administrator's to read,
/// with a session: its log lines can name any project's monitors (#14074).
#[tokio::test]
async fn a_master_administrator_reads_a_global_probes_recent_problems() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    let uri = format!("/api/probe/{GLOBAL_PROBE}/global-recent-problems");
    let reply = fx.get(&uri).bearer(&fx.master).send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "replicas": [{ "level": "warn", "message": "slow DNS" }],
        })
    );
    for id in [PROJECT_PROBE, MISSING] {
        fx.get(&format!("/api/probe/{id}/global-recent-problems"))
            .by_master()
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "This is not a global probe.");
    }
    fx.get("/api/probe/nope/global-recent-problems")
        .by_master()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Probe ID is not valid.");
    assert_needs_a_master_administrators_session(&fx, Verb::Get, &uri).await
}

/// The refusals of a project probe's own page: no credentials (401), no
/// project (400), an API key (422), somebody outside the project (422) -
/// even naming the project the probe belongs to - an id that is not a
/// UUID, and a probe that is not the project's: another project's, a
/// global probe, or none (422), for a master administrator as well.
async fn assert_a_project_probes_page(fx: &Fixture, route: &str) -> TestResult {
    let uri = format!("/api/probe/{PROJECT_PROBE}/{route}");
    fx.get(&uri).project(PROJECT).send().await?.assert_error(
        StatusCode::UNAUTHORIZED,
        "Authentication required. Please sign in to access this resource.",
    );
    fx.get(&uri).bearer(&fx.owner).send().await?.assert_error(
        StatusCode::BAD_REQUEST,
        "Project ID is required. Please pass the project ID in the 'tenantid' header.",
    );
    fx.get(&uri)
        .with_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    fx.get(&uri)
        .by_outsider()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    fx.get(&format!("/api/probe/{FOREIGN_PROBE}/{route}"))
        .bearer(&fx.outsider)
        .project(OTHER_PROJECT)
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    fx.get(&format!("/api/probe/nope/{route}"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Probe ID is not valid.");
    for id in [FOREIGN_PROBE, GLOBAL_PROBE, MISSING] {
        for caller in [
            fx.get(&format!("/api/probe/{id}/{route}")).by_owner(),
            fx.get(&format!("/api/probe/{id}/{route}")).by_master(),
        ] {
            caller
                .send()
                .await?
                .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_THIS_PROJECTS);
        }
    }
    Ok(())
}

/// What a probe needs to keep up with its network devices is for the
/// members of its project who may read both probes and network devices (#14074).
#[tokio::test]
async fn a_probes_device_poll_capacity_is_for_its_projects_readers() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    let uri = format!("/api/probe/{PROJECT_PROBE}/device-poll-capacity");
    let reply = fx.get(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "verdict": "Unknown",
            "deviceCount": 0,
            "pollsDuePerMinute": 0.0,
            "pollsPerMinute": 0.0,
            "suggestedCopies": null,
            "suggestedPollsAtOnceEach": null,
        })
    );
    // A probe's page is for its project's members: being a master admin makes nobody one.
    fx.get(&uri).by_master().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "You are not authorized to access this project's data.",
    );

    grant(&fx.resolver, MEMBER, PROJECT, &["ReadProjectIncident"]);
    fx.get(&uri).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "What a probe needs to keep up takes a role that can read probes.",
    );
    grant(&fx.resolver, MEMBER, PROJECT, &["ReadProjectProbe"]);
    fx.get(&uri).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "What a probe needs to keep up takes a role that can read network devices.",
    );
    for permissions in [
        &["ReadProjectProbe", "NetworkViewer"][..],
        &["ReadNetworkDevice"],
    ] {
        grant(&fx.resolver, MEMBER, PROJECT, permissions);
        fx.get(&uri).by_member().send().await?.assert_ok();
    }
    assert_a_project_probes_page(&fx, "device-poll-capacity").await
}

/// A probe's self-checks, and why its key was last refused, are for the
/// members of its project who may read probes (#14074).
#[tokio::test]
async fn a_probes_self_checks_and_key_refusal_are_for_its_projects_readers() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    let self_checks = format!("/api/probe/{PROJECT_PROBE}/self-checks");
    let key_refusal = format!("/api/probe/{PROJECT_PROBE}/key-refusal");
    let reply = fx.get(&self_checks).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "replicas": [{ "check": "icmp", "ok": true }] })
    );
    let reply = fx.get(&key_refusal).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "refusal": { "at": "2026-01-01T00:00:00Z", "fromAddress": "10.0.0.9" },
        })
    );

    grant(&fx.resolver, MEMBER, PROJECT, &["ReadProjectIncident"]);
    fx.get(&self_checks).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "A probe's self-checks take a role that can read probes.",
    );
    fx.get(&key_refusal).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Why a probe was refused takes a role that can read probes.",
    );
    for permission in ["MonitorViewer", "ReadMonitorProbe", "ReadVMwareVCenter"] {
        grant(&fx.resolver, MEMBER, PROJECT, &[permission]);
        fx.get(&self_checks).by_member().send().await?.assert_ok();
        fx.get(&key_refusal).by_member().send().await?.assert_ok();
    }
    assert_a_project_probes_page(&fx, "self-checks").await?;
    assert_a_project_probes_page(&fx, "key-refusal").await
}

/// What a probe's page asks beside its record is for whoever may read the record: a role added to
/// the one list is added to the other.
#[test]
fn a_probes_page_and_its_record_have_the_same_readers() -> TestResult {
    let probe = find_table("Probe").ok_or("no table of probes")?;
    assert_eq!(PROBE_READ_PERMISSIONS, probe.read_permissions());
    Ok(())
}

/// A probe's recent problems - its log lines can name what its monitors
/// check - are for its project's owners and admins (#14074).
#[tokio::test]
async fn a_probes_recent_problems_take_a_project_owner_or_admin() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    let uri = format!("/api/probe/{PROJECT_PROBE}/recent-problems");
    let reply = fx.get(&uri).by_owner().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "replicas": [{ "level": "warn", "message": "slow DNS" }],
        })
    );
    for permissions in [
        &["ProjectMember"][..],
        &["ReadProjectProbe", "SettingsAdmin"],
    ] {
        grant(&fx.resolver, MEMBER, PROJECT, permissions);
        fx.get(&uri).by_member().send().await?.assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A probe's recent problems and startup settings take a Project Owner or Project Admin.",
        );
    }
    grant(&fx.resolver, MEMBER, PROJECT, &["ProjectAdmin"]);
    fx.get(&uri).by_member().send().await?.assert_ok();
    assert_a_project_probes_page(&fx, "recent-problems").await
}

/// Moving monitors takes two global probes, as in Node: a project's own
/// probe - even one flagged global - is never moved to or from, and nothing
/// is written then.
#[tokio::test]
async fn moving_monitors_takes_two_global_probes() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    fx.store
        .insert_probe(probe(OWNED_GLOBAL_PROBE, Some(PROJECT), "Flagged", true));
    fx.store.insert_monitor(on_probes(
        monitor(MONITOR, PROJECT, "API", "API"),
        &[PROJECT_PROBE, OWNED_GLOBAL_PROBE],
    ));
    fx.store.insert_monitor(on_probes(
        monitor(SECOND_MONITOR, PROJECT, "Site", "Website"),
        &[GLOBAL_PROBE],
    ));
    let move_monitors = |from: &str, to: &str| {
        fx.post(&format!("/api/probe/{from}/move-monitors"))
            .by_master()
            .json(json!({ "toProbeId": to }))
            .send()
    };
    for from in [PROJECT_PROBE, OWNED_GLOBAL_PROBE, FOREIGN_PROBE, MISSING] {
        move_monitors(from, GLOBAL_PROBE).await?.assert_error(
            StatusCode::BAD_REQUEST,
            "The probe to move monitors from is not a global probe.",
        );
    }
    for to in [PROJECT_PROBE, OWNED_GLOBAL_PROBE, FOREIGN_PROBE, MISSING] {
        move_monitors(GLOBAL_PROBE, to).await?.assert_error(
            StatusCode::BAD_REQUEST,
            "The probe to move monitors to is not a global probe.",
        );
    }
    assert_eq!(
        probes_of(&fx, &[MONITOR, SECOND_MONITOR]).await?,
        [vec![PROJECT_PROBE, OWNED_GLOBAL_PROBE], vec![GLOBAL_PROBE]]
    );

    let reply = move_monitors(GLOBAL_PROBE, OTHER_GLOBAL_PROBE).await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "movedMonitorCount": 1, "alreadyOnTargetMonitorCount": 0 })
    );
    assert_eq!(
        probes_of(&fx, &[MONITOR, SECOND_MONITOR]).await?,
        [
            vec![PROJECT_PROBE, OWNED_GLOBAL_PROBE],
            vec![OTHER_GLOBAL_PROBE]
        ]
    );
    Ok(())
}

/// Moving monitors leaves a monitor the destination already runs as it
/// was, on both probes, as in Node; every other monitor of the probe moved
/// from, whatever its project, moves to the destination.
#[tokio::test]
async fn moving_monitors_keeps_those_already_on_both_probes() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    fx.store.insert_monitor(on_probes(
        monitor(MONITOR, PROJECT, "API", "API"),
        &[GLOBAL_PROBE, OTHER_GLOBAL_PROBE],
    ));
    fx.store.insert_monitor(on_probes(
        monitor(SECOND_MONITOR, PROJECT, "Site", "Website"),
        &[PROJECT_PROBE, GLOBAL_PROBE],
    ));
    fx.store.insert_monitor(on_probes(
        monitor(FOREIGN_MONITOR, OTHER_PROJECT, "Theirs", "API"),
        &[GLOBAL_PROBE],
    ));
    let reply = fx
        .post(&format!("/api/probe/{GLOBAL_PROBE}/move-monitors"))
        .by_master()
        .json(json!({ "toProbeId": OTHER_GLOBAL_PROBE }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "movedMonitorCount": 2, "alreadyOnTargetMonitorCount": 1 })
    );
    assert_eq!(
        probes_of(&fx, &[MONITOR, SECOND_MONITOR, FOREIGN_MONITOR]).await?,
        [
            vec![GLOBAL_PROBE, OTHER_GLOBAL_PROBE],
            vec![PROJECT_PROBE, OTHER_GLOBAL_PROBE],
            vec![OTHER_GLOBAL_PROBE],
        ]
    );
    Ok(())
}

/// Only a global probe goes on the monitors of every project, as in Node:
/// asking how many it would go on is refused for any other, as adding it
/// is, and nothing is written then.
#[tokio::test]
async fn only_a_global_probe_is_added_to_every_projects_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    fx.store
        .insert_probe(probe(OWNED_GLOBAL_PROBE, Some(PROJECT), "Flagged", true));
    fx.store
        .insert_monitor(monitor(MONITOR, PROJECT, "API", "API"));
    for id in [PROJECT_PROBE, OWNED_GLOBAL_PROBE, FOREIGN_PROBE, MISSING] {
        let uri = format!("/api/probe/{id}/add-to-existing-monitors");
        for caller in [fx.get(&uri).by_master(), fx.post(&uri).by_master()] {
            caller.send().await?.assert_error(
                StatusCode::BAD_REQUEST,
                "Only a global probe can be added to the monitors of every project.",
            );
        }
    }
    assert!(stored_monitor(&fx, MONITOR).await?.probe_ids.is_empty());
    Ok(())
}

/// Moving a probe's monitors is a master administrator's, with a session,
/// and names another global probe to move them to, as in Node. Node finds
/// the two probes by their IDs as written, against the lower case Postgres
/// answers with, so a probe named in capitals is no global probe there.
#[tokio::test]
async fn moving_monitors_names_another_probe_to_move_them_to() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    fx.store
        .insert_probe(probe(LETTERED_GLOBAL_PROBE, None, "AP South", true));
    let uri = format!("/api/probe/{GLOBAL_PROBE}/move-monitors");
    let pick_one = "Pick the global probe to move the monitors to.";
    let cases = [
        (json!({}), pick_one),
        (json!({ "toProbeId": 7 }), pick_one),
        (json!({ "toProbeId": "nope" }), pick_one),
        (
            json!({ "toProbeId": format!(" {GLOBAL_PROBE} ") }),
            "Pick another global probe to move the monitors to.",
        ),
        (
            json!({ "toProbeId": LETTERED_GLOBAL_PROBE.to_uppercase() }),
            "The probe to move monitors to is not a global probe.",
        ),
    ];
    for (body, message) in cases {
        fx.post(&uri)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    fx.post(&uri)
        .by_master()
        .raw(b"{")
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid JSON request body.");
    fx.post("/api/probe/nope/move-monitors")
        .by_master()
        .json(json!({ "toProbeId": OTHER_GLOBAL_PROBE }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Probe ID is not valid.");
    fx.post(&format!(
        "/api/probe/{}/move-monitors",
        LETTERED_GLOBAL_PROBE.to_uppercase()
    ))
    .by_master()
    .json(json!({ "toProbeId": OTHER_GLOBAL_PROBE }))
    .send()
    .await?
    .assert_error(
        StatusCode::BAD_REQUEST,
        "The probe to move monitors from is not a global probe.",
    );
    assert_needs_a_master_administrators_session(&fx, Verb::Post, &uri).await
}

/// A global probe goes on every monitor of a kind probes check that it is
/// not on yet, in any project, as in Node (`GlobalProbeAddToMonitors`):
/// asked first how many that is, then added, and named in any letter case.
#[tokio::test]
async fn a_global_probe_is_added_to_the_probed_monitors_it_is_not_on() -> TestResult {
    let fx = Fixture::new()?;
    seed_probes(&fx);
    fx.store.insert_monitor(on_probes(
        monitor(MONITOR, PROJECT, "API", "API"),
        &[GLOBAL_PROBE],
    ));
    fx.store.insert_monitor(on_probes(
        monitor(SECOND_MONITOR, PROJECT, "Site", "Website"),
        &[PROJECT_PROBE],
    ));
    fx.store
        .insert_monitor(monitor(FOREIGN_MONITOR, OTHER_PROJECT, "Theirs", "API"));
    fx.store.insert_monitor(monitor(
        KUBERNETES_MONITOR,
        PROJECT,
        "Cluster",
        "Kubernetes",
    ));
    fx.store
        .insert_monitor(monitor(SERVER_MONITOR, PROJECT, "By hand", "Manual"));
    let uri = format!("/api/probe/{GLOBAL_PROBE}/add-to-existing-monitors");
    let reply = fx.get(&uri).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "monitorCount": 2 }));
    let reply = fx.post(&uri).bearer(&fx.master).send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "addedMonitorCount": 2 }));
    assert_eq!(
        probes_of(
            &fx,
            &[
                MONITOR,
                SECOND_MONITOR,
                FOREIGN_MONITOR,
                KUBERNETES_MONITOR,
                SERVER_MONITOR
            ]
        )
        .await?,
        [
            vec![GLOBAL_PROBE],
            vec![PROJECT_PROBE, GLOBAL_PROBE],
            vec![GLOBAL_PROBE],
            vec![],
            vec![],
        ]
    );
    let reply = fx.get(&uri).by_master().send().await?;
    assert_eq!(reply.json, json!({ "monitorCount": 0 }));
    let reply = fx.post(&uri).by_master().send().await?;
    assert_eq!(reply.json, json!({ "addedMonitorCount": 0 }));
    fx.store
        .insert_probe(probe(LETTERED_GLOBAL_PROBE, None, "AP South", true));
    let in_capitals = format!(
        "/api/probe/{}/add-to-existing-monitors",
        LETTERED_GLOBAL_PROBE.to_uppercase()
    );
    let reply = fx.get(&in_capitals).by_master().send().await?;
    assert_eq!(reply.json, json!({ "monitorCount": 3 }));
    for verb in [Verb::Get, Verb::Post] {
        request(&fx, verb, "/api/probe/nope/add-to-existing-monitors")
            .by_master()
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Probe ID is not valid.");
        assert_needs_a_master_administrators_session(&fx, verb, &uri).await?;
    }
    Ok(())
}

// ============================================================================
// PacketCaptureAPI
// ============================================================================

/// The audit log's entry number `sequence`: `OWNER` did `operation` to `capture` at `at_ms`.
fn told_by_owner(sequence: u64, operation: &str, capture: &str, at_ms: i64) -> AuditLogEntry {
    AuditLogEntry {
        sequence,
        update: AuditUpdate {
            event: AuditEvent {
                table_name: "PacketCapture".to_string(),
                operation: operation.to_string(),
                record_id: capture.to_string(),
                tenant_id: Some(PROJECT.to_string()),
                user_id: Some(OWNER.to_string()),
                actor_type: "User".to_string(),
                actor_id: Some(OWNER.to_string()),
                api_key_name: None,
                mcp_client_name: None,
                workflow_name: None,
                workflow_run_as_audit: None,
            },
            before: Map::new(),
            after: Map::new(),
            include_columns: Vec::new(),
        },
        recorded_at_ms: at_ms,
    }
}

/// The capture's file, as base64, once the download is written to the
/// project's audit log with who took it.
#[tokio::test]
async fn a_completed_captures_file_is_downloaded_and_audited() -> TestResult {
    let fx = Fixture::new()?;
    seed_captures(&fx);
    let uri = format!("/api/packet-capture/{CAPTURE}/download");
    let reply = fx.post(&uri).by_owner().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "fileName": "capture.pcap",
            "fileType": "application/vnd.tcpdump.pcap",
            "sizeInBytes": 4,
            "base64": "1MOyoQ==",
        })
    );
    fx.store
        .insert_file(pcap_file(PCAP_FILE, Some(PROJECT), " "));
    let reply = fx.post(&uri).with_read_only_api_key().send().await?;
    assert_eq!(reply.json["fileName"], "packet-capture.pcap");
    let by_owner = told_by_owner(1, "download", CAPTURE, fx.now_ms());
    let mut by_key = told_by_owner(2, "download", CAPTURE, fx.now_ms());
    let event = &mut by_key.update.event;
    event.user_id = None;
    event.actor_type = "ApiKey".to_string();
    event.actor_id = Some("0a000000-0000-4000-8000-0000000000a2".to_string());
    event.api_key_name = Some("Read only".to_string());
    assert_eq!(fx.store.list_audit_logs().await?, [by_owner, by_key]);
    Ok(())
}

/// A capture with no file of its own project to send is refused as having
/// none, and nothing is audited; a capture of another project is not found.
#[tokio::test]
async fn a_capture_without_a_file_of_its_project_is_not_downloaded() -> TestResult {
    let fx = Fixture::new()?;
    seed_captures(&fx);
    fx.store.insert_packet_capture(capture(
        "32000000-0000-4000-8000-000000000004",
        PROJECT,
        "Completed",
        None,
    ));
    fx.store.insert_packet_capture(capture(
        "32000000-0000-4000-8000-000000000005",
        PROJECT,
        "Completed",
        Some(MISSING),
    ));
    fx.store.insert_packet_capture(capture(
        "32000000-0000-4000-8000-000000000006",
        PROJECT,
        "Completed",
        Some(FOREIGN_PCAP_FILE),
    ));
    fx.store.insert_file(pcap_file(
        "33000000-0000-4000-8000-000000000007",
        None,
        "nobodys.pcap",
    ));
    fx.store.insert_packet_capture(capture(
        "32000000-0000-4000-8000-000000000007",
        PROJECT,
        "Completed",
        Some("33000000-0000-4000-8000-000000000007"),
    ));
    for id in [
        RUNNING_CAPTURE,
        PENDING_CAPTURE,
        "32000000-0000-4000-8000-000000000004",
        "32000000-0000-4000-8000-000000000005",
        "32000000-0000-4000-8000-000000000006",
        "32000000-0000-4000-8000-000000000007",
    ] {
        fx.post(&format!("/api/packet-capture/{id}/download"))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, PACKET_CAPTURE_FILE_GONE_MESSAGE);
    }
    for id in [FOREIGN_CAPTURE, MISSING] {
        fx.post(&format!("/api/packet-capture/{id}/download"))
            .by_owner()
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, PACKET_CAPTURE_NOT_FOUND_MESSAGE);
    }
    fx.post("/api/packet-capture/nope/download")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid packetCaptureId.");
    assert!(fx.store.list_audit_logs().await?.is_empty());

    let uri = format!("/api/packet-capture/{CAPTURE}/download");
    fx.post(&uri).project(PROJECT).send().await?.assert_error(
        StatusCode::UNAUTHORIZED,
        "Authentication required. Please sign in to access this resource.",
    );
    fx.post(&uri).bearer(&fx.owner).send().await?.assert_error(
        StatusCode::BAD_REQUEST,
        "Project ID is required. Please pass the project ID in the 'tenantid' header.",
    );
    Ok(())
}

/// Downloading a capture's file takes Project Owner, Project Admin,
/// Download Packet Capture or Network Admin, as in Node: the file holds the
/// traffic itself, so being a member, reading captures or starting them is
/// not enough.
#[tokio::test]
async fn downloading_a_capture_takes_the_download_packet_capture_permission() -> TestResult {
    let fx = Fixture::new()?;
    seed_captures(&fx);
    let uri = format!("/api/packet-capture/{CAPTURE}/download");
    let refused: [&[&str]; 5] = [
        &["ProjectMember"],
        &["ReadPacketCapture"],
        &["CreatePacketCapture"],
        &["NetworkMember", "NetworkViewer"],
        &["EditPacketCapture", "ManagePacketCapture"],
    ];
    for permissions in refused {
        grant(&fx.resolver, MEMBER, PROJECT, permissions);
        fx.post(&uri)
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, DOWNLOAD_REFUSED);
    }
    fx.post(&uri)
        .by_outsider()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, DOWNLOAD_REFUSED);
    assert!(fx.store.list_audit_logs().await?.is_empty());

    for permission in ["ProjectAdmin", "DownloadPacketCapture", "NetworkAdmin"] {
        grant(&fx.resolver, MEMBER, PROJECT, &[permission]);
        fx.post(&uri).by_member().send().await?.assert_ok();
    }
    fx.post(&uri).by_master().send().await?.assert_ok();
    assert_eq!(fx.store.list_audit_logs().await?.len(), 4);
    Ok(())
}

/// Stopping a capture takes what starting one takes, as in Node: Project
/// Owner, Project Admin, Create Packet Capture or Network Admin.
#[tokio::test]
async fn stopping_a_capture_takes_the_permission_to_start_one() -> TestResult {
    let fx = Fixture::new()?;
    seed_captures(&fx);
    let uri = format!("/api/packet-capture/{RUNNING_CAPTURE}/stop");
    let refused: [&[&str]; 5] = [
        &["ProjectMember"],
        &["ReadPacketCapture"],
        &["DownloadPacketCapture"],
        &["NetworkMember", "NetworkViewer"],
        &["EditPacketCapture", "ManagePacketCapture"],
    ];
    for permissions in refused {
        grant(&fx.resolver, MEMBER, PROJECT, permissions);
        fx.post(&uri)
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, STOP_REFUSED);
    }
    fx.post(&uri)
        .by_outsider()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, STOP_REFUSED);
    assert_eq!(
        stored_capture(&fx, RUNNING_CAPTURE).await?.status,
        "Running"
    );
    assert!(fx.store.list_audit_logs().await?.is_empty());

    for permission in ["CreatePacketCapture", "NetworkAdmin", "ProjectAdmin"] {
        grant(&fx.resolver, MEMBER, PROJECT, &[permission]);
        fx.post(&uri).by_member().send().await?.assert_ok();
    }
    fx.post(&uri).by_master().send().await?.assert_ok();

    fx.post(&uri).project(PROJECT).send().await?.assert_error(
        StatusCode::UNAUTHORIZED,
        "Authentication required. Please sign in to access this resource.",
    );
    fx.post(&uri).bearer(&fx.owner).send().await?.assert_error(
        StatusCode::BAD_REQUEST,
        "Project ID is required. Please pass the project ID in the 'tenantid' header.",
    );
    for (caller, refusal) in [
        (fx.post(&uri).with_read_only_api_key(), READ_ONLY),
        (fx.post(&uri).through_read_only_mcp(), READ_ONLY_MCP),
    ] {
        caller
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refusal);
    }
    Ok(())
}

/// Only a running capture is asked to stop, as in Node
/// (`PacketCaptureService.requestStop`): it stays Running, keeping when it
/// was first asked however often it is asked again, for its probe to read
/// when it next asks. The audit log says once who asked, and when: asking
/// again changes nothing. A capture not started yet is to be deleted instead,
/// and one that has finished is left as it was.
#[tokio::test]
async fn only_a_running_capture_is_asked_to_stop() -> TestResult {
    let fx = Fixture::new()?;
    seed_captures(&fx);
    fx.store
        .insert_packet_capture(capture(FAILED_CAPTURE, PROJECT, "Failed", None));
    let stop = |id: &str| {
        fx.post(&format!("/api/packet-capture/{id}/stop"))
            .by_owner()
            .send()
    };
    let first_asked = fx.now_ms();
    for _ in 1..=2 {
        let reply = stop(RUNNING_CAPTURE).await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "result": "ok" }));
        fx.advance_ms(60_000);
    }
    let running = stored_capture(&fx, RUNNING_CAPTURE).await?;
    assert_eq!(running.status, "Running");
    assert_eq!(running.stop_requested_at_ms, Some(first_asked));
    let stopped = told_by_owner(1, "update", RUNNING_CAPTURE, first_asked).telling(
        "stopRequestedAt",
        Value::Null,
        json!("2026-01-01T00:00:00.000Z"),
    );
    assert_eq!(fx.store.list_audit_logs().await?, [stopped]);

    stop(PENDING_CAPTURE).await?.assert_error(
        StatusCode::BAD_REQUEST,
        "This capture has not started yet. Delete it instead.",
    );
    for id in [CAPTURE, FAILED_CAPTURE] {
        stop(id).await?.assert_error(
            StatusCode::BAD_REQUEST,
            "This capture has already finished.",
        );
    }
    for id in [FOREIGN_CAPTURE, MISSING] {
        stop(id)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, PACKET_CAPTURE_NOT_FOUND_MESSAGE);
    }
    fx.post("/api/packet-capture/nope/stop")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid packetCaptureId.");
    for (id, status) in [
        (PENDING_CAPTURE, "Pending"),
        (CAPTURE, "Completed"),
        (FAILED_CAPTURE, "Failed"),
    ] {
        let left = stored_capture(&fx, id).await?;
        assert_eq!(
            (left.status.as_str(), left.stop_requested_at_ms),
            (status, None)
        );
    }
    assert_eq!(fx.store.list_audit_logs().await?.len(), 1);
    Ok(())
}

/// A capture that finished between being read and being asked to stop is
/// refused as finished, as Node's statement finds it no longer running.
#[tokio::test]
async fn a_capture_that_finished_meanwhile_is_not_asked_to_stop() -> TestResult {
    let fx = Fixture::new()?;
    seed_captures(&fx);
    assert_eq!(
        fx.store
            .request_packet_capture_stop(PROJECT, CAPTURE, fx.now_ms())
            .await?,
        None
    );
    assert_eq!(
        fx.store
            .request_packet_capture_stop(OTHER_PROJECT, RUNNING_CAPTURE, fx.now_ms())
            .await?,
        None
    );
    assert_eq!(
        stored_capture(&fx, CAPTURE).await?.stop_requested_at_ms,
        None
    );
    Ok(())
}

// ============================================================================
// Each model's permissions (Node's ORM permission layer, #13886)
// ============================================================================

// Node's words, from running its `TablePermission` for the same callers.
const UPDATE_MONITORS_REFUSED: &str = "You do not have permission to update monitors. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Monitor Admin, Monitor Member, Edit Monitor.";
const READ_GROUPS_REFUSED: &str = "You do not have permission to read monitor groups. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor Group.";
const READ_TEMPLATES_REFUSED: &str = "You do not have permission to read monitor templates. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor Template.";
const BLOCKED_BY_OPS: &str = "You are not authorized to read Monitor Group because Project Member is in the \"Ops\" team's permission block list.";

/// A Viewer, and a key that holds no more, read monitors but change none:
/// switching a group's monitoring, syncing, linking and unlinking a
/// template's monitors are refused in Node's words, and nothing changes.
#[tokio::test]
async fn a_viewer_and_a_viewers_key_may_not_change_monitors() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    seed_templates(&fx);
    fx.make_member(&["Viewer"]);
    let routes = [
        format!("/api/monitor-group/turn-monitoring-off/{GROUP}"),
        format!("/api/monitor-template/{TEMPLATE}/sync-to-linked-monitors"),
        format!("/api/monitor-template/{TEMPLATE}/sync-to-monitor/{MONITOR}"),
        format!("/api/monitor-template/{OTHER_TEMPLATE}/link-monitor/{MONITOR}"),
        format!("/api/monitor-template/{TEMPLATE}/unlink-monitor/{MONITOR}"),
    ];
    for uri in &routes {
        for call in [fx.post(uri).by_member(), fx.post(uri).with_viewer_api_key()] {
            call.send()
                .await?
                .assert_error(StatusCode::UNPROCESSABLE_ENTITY, UPDATE_MONITORS_REFUSED);
        }
    }
    let kept = stored_monitor(&fx, MONITOR).await?;
    assert!(!kept.is_monitoring_off);
    assert_eq!(kept.monitor_template_id.as_deref(), Some(TEMPLATE));

    // What a Viewer may do, they do: a template that links nothing is
    // synced without asking anything of the monitors.
    let uri = format!("/api/monitor-template/{OTHER_TEMPLATE}/sync-to-linked-monitors");
    let reply = fx.post(&uri).with_viewer_api_key().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["syncedMonitors"], 0);
    let reply = fx
        .post(&format!("/api/monitor-group/current-status/{GROUP}"))
        .with_viewer_api_key()
        .send()
        .await?;
    reply.assert_ok();
    // A group whose monitors are all switched already asks nothing of them.
    let uri = format!("/api/monitor-group/turn-monitoring-off/{EMPTY_GROUP}");
    let reply = fx.post(&uri).by_member().send().await?;
    assert_eq!(reply.json["changedCount"], 0);
    Ok(())
}

/// Reading a group or a template takes its model's read permission, and a
/// team's block on it takes the table away whatever else is allowed.
#[tokio::test]
async fn reading_a_group_or_a_template_takes_its_models_permission() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    seed_templates(&fx);
    fx.make_member(&["ReadProjectMonitor"]);
    for route in ["current-status", "timeline", "monitoring-summary"] {
        fx.post(&format!("/api/monitor-group/{route}/{GROUP}"))
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_GROUPS_REFUSED);
    }
    fx.post(&format!(
        "/api/monitor-template/{TEMPLATE}/sync-to-linked-monitors"
    ))
    .by_member()
    .send()
    .await?
    .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_TEMPLATES_REFUSED);

    fx.make_member_rows(vec![
        UserPermission::allow("ProjectMember"),
        UserPermission::block("ProjectMember").with_team(OWNERS_TEAM, Some("Ops")),
    ]);
    fx.post(&format!("/api/monitor-group/current-status/{GROUP}"))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, BLOCKED_BY_OPS);
    Ok(())
}

/// A group's status events are its monitors' status history: who may read
/// the group and its monitors, and not that history, is not told them.
#[tokio::test]
async fn a_groups_timeline_takes_the_read_of_status_history() -> TestResult {
    let fx = Fixture::new()?;
    seed_groups(&fx);
    let timeline = format!("/api/monitor-group/timeline/{GROUP}");
    let reads_both = ["ReadMonitorGroup", "ReadProjectMonitor"];
    fx.make_member(&reads_both);
    fx.post(&format!("/api/monitor-group/current-status/{GROUP}"))
        .by_member()
        .send()
        .await?
        .assert_ok();
    let refused = "You do not have permission to read this monitor group's status history.";
    fx.post(&timeline)
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refused);

    // A team's block on the history holds, whatever else is allowed.
    fx.make_member_rows(vec![
        UserPermission::allow("ProjectMember"),
        UserPermission::block("ReadMonitorStatusTimeline").with_team(OWNERS_TEAM, Some("Ops")),
    ]);
    fx.post(&timeline)
        .by_member()
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not authorized to read Monitor Status Event because Read Monitor Status Timeline is in the \"Ops\" team's permission block list.",
        );

    let [group, monitors] = reads_both;
    fx.make_member(&[group, monitors, "ReadMonitorStatusTimeline"]);
    let reply = fx.post(&timeline).by_member().send().await?;
    reply.assert_ok();
    assert!(reply.json["data"].is_array());
    // A key reads what its permissions let it, as before.
    let reply = fx.post(&timeline).with_viewer_api_key().send().await?;
    reply.assert_ok();
    Ok(())
}

/// A group, a template or a monitor whose labels the caller's grants do not
/// reach is not found, and a block on a label takes the records carrying it
/// away; a monitor of the group the caller may not change is not switched.
#[tokio::test]
async fn records_the_callers_labels_do_not_reach_are_not_found() -> TestResult {
    const PRODUCTION: &str = "6c000000-0000-4000-8000-000000000001";
    const STAGING: &str = "6c000000-0000-4000-8000-000000000002";
    let fx = Fixture::new()?;
    seed_groups(&fx);
    seed_templates(&fx);
    fx.store.insert_monitor_group(MonitorGroupRecord {
        label_ids: vec![STAGING.to_string()],
        ..group(GROUP, PROJECT, &[MONITOR, SECOND_MONITOR])
    });
    fx.store.insert_monitor(MonitorRecord {
        label_ids: vec![STAGING.to_string()],
        ..monitor(MONITOR, PROJECT, "API", "API")
    });
    fx.make_member_rows(vec![
        UserPermission::allow("ProjectMember").with_labels([PRODUCTION])
    ]);
    fx.post(&format!("/api/monitor-group/current-status/{GROUP}"))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Monitor group not found.");
    fx.post(&format!(
        "/api/monitor-template/{TEMPLATE}/sync-to-monitor/{MONITOR}"
    ))
    .by_member()
    .send()
    .await?
    .assert_error(
        StatusCode::BAD_REQUEST,
        MONITOR_TEMPLATE_UNREACHABLE_MESSAGE,
    );

    // Allowed everywhere but blocked on staging: the group is read, and
    // its staging monitor is not switched.
    fx.make_member_rows(vec![
        UserPermission::allow("ProjectMember"),
        UserPermission::block("ProjectMember").with_labels([STAGING]),
    ]);
    fx.post(&format!("/api/monitor-group/current-status/{GROUP}"))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Monitor group not found.");
    fx.store
        .insert_monitor_group(group(GROUP, PROJECT, &[MONITOR]));
    let uri = format!("/api/monitor-group/turn-monitoring-off/{GROUP}");
    let reply = fx.post(&uri).by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["changedCount"], 0);
    assert!(!stored_monitor(&fx, MONITOR).await?.is_monitoring_off);
    fx.get(&format!("/api/monitor/uptime-summary/{MONITOR}"))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_THIS_PROJECTS);
    // Cloud resource suggestions return empty list for label-hidden monitor (`#13942`).
    let reply = fx
        .get(&format!(
            "/api/monitor/cloud-resource-suggestions/{MONITOR}"
        ))
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "suggestions": [] }));
    Ok(())
}

/// The monitor routes that act as the person who asks refuse a key as
/// Node does, and a person without the model's permission in the route's
/// own words.
#[tokio::test]
async fn the_monitor_routes_ask_each_models_permission_in_nodes_words() -> TestResult {
    let fx = Fixture::new()?;
    seed_templates(&fx);
    seed_template_changes(&fx).await?;
    let reads_monitors = "You do not have permission to read this project's monitors.";
    let person_routes: Vec<(Verb, String, &str)> = vec![
        (
            Verb::Post,
            "/api/monitor/recommendation-coverage".to_string(),
            reads_monitors,
        ),
        (
            Verb::Post,
            "/api/monitor/kubernetes-warning-events-monitors".to_string(),
            reads_monitors,
        ),
        (
            Verb::Post,
            "/api/monitor/host-service-monitors".to_string(),
            reads_monitors,
        ),
        (
            Verb::Get,
            "/api/monitor/active-monitor-limit".to_string(),
            reads_monitors,
        ),
        (
            Verb::Post,
            "/api/monitor/list-telemetry".to_string(),
            "You do not have permission to read this project's monitor probes.",
        ),
        (
            Verb::Get,
            format!("/api/monitor/uptime-summary/{MONITOR}"),
            "You do not have permission to read this monitor's status history.",
        ),
        (
            Verb::Get,
            format!("/api/monitor/cloud-resource-suggestions/{MONITOR}"),
            reads_monitors,
        ),
        (
            Verb::Get,
            format!("/api/monitor-group/uptime-summary/{GROUP}"),
            "You do not have permission to read this monitor group's status history.",
        ),
        (
            Verb::Get,
            format!("/api/monitor-template-change/change/{CHANGE}"),
            "You may not see this project's monitors, so you cannot see changes of their template.",
        ),
        (
            Verb::Get,
            "/api/monitor-template-change/project/active".to_string(),
            "You may not see this project's monitors, so you cannot see changes of their template.",
        ),
    ];
    for (verb, uri, refusal) in &person_routes {
        request(&fx, *verb, uri)
            .with_viewer_api_key()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
        fx.make_member(&["ReadProjectIncident"]);
        request(&fx, *verb, uri)
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refusal);
    }
    fx.post("/api/monitor/series-open-records")
        .by_member()
        .json(json!({ "kind": "Alert" }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to read this project's alerts.",
        );
    fx.post("/api/monitor/series-open-records")
        .by_member()
        .json(json!({ "monitorId": MONITOR, "kind": "Incident", "fingerprints": [] }))
        .send()
        .await?
        .assert_ok();
    // A master admin reads any project's series and telemetry.
    fx.post("/api/monitor/series-open-records")
        .by_master()
        .json(json!({ "monitorId": MONITOR, "kind": "Incident", "fingerprints": [] }))
        .send()
        .await?
        .assert_ok();
    fx.post("/api/monitor/list-telemetry")
        .by_master()
        .json(json!({ "monitorIds": [] }))
        .send()
        .await?
        .assert_ok();

    // A Viewer reads, and may not convert a query into a monitor or change
    // a template's monitors.
    fx.make_member(&["Viewer"]);
    fx.post("/api/monitor/import/convert-query-with-ai")
        .by_member()
        .json(json!({ "query": "up" }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Converting a query with OneUptime AI takes a role that can create monitors.",
        );
    let change_refused = "You may not edit monitors in this project, so you cannot change their template. Ask a Project Owner or Project Admin.";
    for uri in [
        format!("/api/monitor-template-change/change/{CHANGE}/stop"),
        format!("/api/monitor-template-change/change/{STOPPED_CHANGE}/retry"),
    ] {
        fx.post(&uri)
            .by_member()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, change_refused);
    }
    fx.post("/api/monitor-template-change/start")
        .by_member()
        .json(json!({ "monitorTemplateId": TEMPLATE }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, change_refused);
    let reply = fx
        .get("/api/monitor-template-change/project/active")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    Ok(())
}

/// A team's block on monitors holds for the changes of their template,
/// whatever else the person is allowed: one blocked from reading monitors
/// sees no change of them, one blocked from editing them makes none.
#[tokio::test]
async fn a_block_on_monitors_holds_for_changes_of_their_template() -> TestResult {
    let fx = Fixture::new()?;
    seed_templates(&fx);
    seed_template_changes(&fx).await?;
    let change = "/api/monitor-template-change";
    let reads = [
        format!("{change}/change/{CHANGE}"),
        format!("{change}/template/{TEMPLATE}/active"),
        format!("{change}/project/active"),
        format!("{change}/auto-import-rule/{RULE}/monitors"),
    ];
    let writes = [
        format!("{change}/start"),
        format!("{change}/change/{CHANGE}/stop"),
        format!("{change}/change/{STOPPED_CHANGE}/retry"),
    ];
    let see_refused =
        "You may not see this project's monitors, so you cannot see changes of their template.";
    let change_refused = "You may not edit monitors in this project, so you cannot change their template. Ask a Project Owner or Project Admin.";
    let start = json!({ "monitorTemplateId": TEMPLATE, "allLinkedToTemplate": true });
    for blocked in ["ReadProjectMonitor", "EditProjectMonitor"] {
        fx.make_member_rows(vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block(blocked).with_team(OWNERS_TEAM, Some("Ops")),
        ]);
        for uri in &writes {
            fx.post(uri)
                .by_member()
                .json(start.clone())
                .send()
                .await?
                .assert_error(StatusCode::UNPROCESSABLE_ENTITY, change_refused);
        }
        for uri in &reads {
            let reply = fx.get(uri).by_member().send().await?;
            if blocked == "ReadProjectMonitor" {
                reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, see_refused);
            } else {
                assert_ne!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
            }
        }
    }
    // Nothing was stopped, nor started.
    let running = stored_template_change(&fx, CHANGE).await?;
    assert_eq!(running.stop_requested_at_ms, None);
    let changes = fx.store.list_monitor_template_changes(PROJECT).await?;
    assert_eq!(changes.len(), 3);

    // Without the block the same person stops it.
    fx.make_member(&["ProjectMember"]);
    fx.post(&format!("{change}/change/{CHANGE}/stop"))
        .by_member()
        .send()
        .await?
        .assert_ok();
    Ok(())
}
