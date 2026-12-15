//! Monitors and what hangs off them, kept in Node's tables: `Monitor`, its
//! probes (`MonitorProbe`) and labels (`MonitorLabel`); its status timeline
//! (`MonitorStatusTimeline`, an event's `isOperational` read from its
//! `MonitorStatus`); templates (`MonitorTemplate`, `MonitorTemplateLabel`, a
//! template's monitors being those that name it) and their changes
//! (`MonitorTemplateChange`); groups (`MonitorGroup`, `MonitorGroupResource`,
//! `MonitorGroupLabel`); probes (`Probe`) and packet captures
//! (`PacketCapture`).
//!
//! Kept in none of them, so read as a new record holds it and never written:
//! the cloud resources suggested for a monitor (Node works them out from the
//! project's cloud connections when asked), when a template last synced to
//! its monitors, how often a template change was retried (Node retries one as
//! a new change), and what a probe reports to Valkey rather than to its row
//! (device poll capacity and load, self-checks, key refusal, recent
//! problems). A monitor is active unless it is Manual, as Node's active
//! monitor limit counts it.
//!
//! An audited change goes to the store's audit emitter, when it has one.
//! Node keeps its audit log in ClickHouse, so none is listed from here.

use super::{
    at, failed, flag, id_of, ms_of, optional_id, required_id, required_ids, text, unsigned,
    uuid_text, PgCoreStore, SYSTEM_ACTOR,
};
use crate::monitors_parity::normalize_cloud_endpoint_host;
use crate::probe_valkey;
use crate::shown_image_access::{enrich_props_for_project, extract_row_uuid, is_access_refusal};
use crate::state::{
    AuditLogEntry, AutoImportRuleRecord, CloudEndpointSuggestion, GlobalProbeMove,
    GlobalRunnerRecord, MonitorGroupRecord, MonitorProbeTelemetry, MonitorRecord,
    MonitorStatusRecord, MonitorStatusTimelineRow, MonitorStore, MonitorTemplateChangeRecord,
    MonitorTemplateChangeSettings, MonitorTemplateRecord, PacketCaptureRecord, ProbeRecord,
    SeriesOpenRecord, MANUAL_MONITOR_TYPE,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{
    find_table, AuditEvent, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

/// Who Node records as moving or adding a global probe's monitors
/// (`RecordActorType.MasterAdmin`).
const MASTER_ADMIN_ACTOR: &str = "MasterAdmin";

/// The advisory lock a global probe's monitors are moved or added under, one
/// change at a time (`MOVE_GLOBAL_PROBE_MONITORS_LOCK_KEY`).
const GLOBAL_PROBE_MOVE_LOCK_KEY: &str = "global-probe-monitor-move";

/// How Node takes that lock, in the change's own transaction.
const GLOBAL_PROBE_MOVE_LOCK_STATEMENT: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

/// A monitor's own columns, of the monitors `$where` picks, oldest first.
macro_rules! monitors_where {
    ($where:literal) => {
        concat!(
            r#"SELECT "_id", "projectId", "name", "monitorType", "currentMonitorStatusId",
               "disableActiveMonitoring", "isArchived",
               "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "monitorSteps",
               "monitoringInterval", "minimumProbeAgreement", "customFields",
               "monitorTemplateId", "networkDeviceId"
               FROM "Monitor" WHERE "deletedAt" IS NULL AND "#,
            $where,
            r#" ORDER BY "createdAt", "_id""#
        )
    };
}

/// Monitor `$1`'s status events, `$order`ed: when one started is when it was
/// written, for an event written without (Node sets it on create).
macro_rules! timeline_of_monitor {
    ($order:literal) => {
        concat!(
            r#"SELECT t."_id", t."projectId", t."monitorId", t."monitorStatusId",
               COALESCE(s."isOperationalState", false) AS "isOperational", t."isMonitoringOff",
               COALESCE(t."startsAt", t."createdAt") AS "startsAt", t."endsAt",
               t."statusChangeLog", t."rootCause", t."isOwnerNotified"
               FROM "MonitorStatusTimeline" t
               LEFT JOIN "MonitorStatus" s ON s."_id" = t."monitorStatusId"
               WHERE t."monitorId" = $1 AND t."deletedAt" IS NULL
               ORDER BY "#,
            $order
        )
    };
}

/// A monitor's own columns written; its project and slug only when it is
/// made, and nothing when nothing changed.
const UPSERT_MONITOR: &str = r#"
    INSERT INTO "Monitor" AS m ("_id", "projectId", "name", "slug", "monitorType",
      "currentMonitorStatusId", "disableActiveMonitoring", "isArchived",
      "disableActiveMonitoringBecauseOfManualIncident",
      "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "monitorSteps",
      "monitoringInterval", "minimumProbeAgreement", "customFields",
      "monitorTemplateId", "networkDeviceId", "version", "createdByActorType", "createdAt",
      "updatedAt")
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, 1, $17, now(), now())
    ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
      "monitorType" = EXCLUDED."monitorType",
      "currentMonitorStatusId" = EXCLUDED."currentMonitorStatusId",
      "disableActiveMonitoring" = EXCLUDED."disableActiveMonitoring",
      "isArchived" = EXCLUDED."isArchived",
      "disableActiveMonitoringBecauseOfManualIncident" =
        EXCLUDED."disableActiveMonitoringBecauseOfManualIncident",
      "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" =
        EXCLUDED."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
      "monitorSteps" = EXCLUDED."monitorSteps",
      "monitoringInterval" = EXCLUDED."monitoringInterval",
      "minimumProbeAgreement" = EXCLUDED."minimumProbeAgreement",
      "customFields" = EXCLUDED."customFields",
      "monitorTemplateId" = EXCLUDED."monitorTemplateId",
      "networkDeviceId" = EXCLUDED."networkDeviceId", "version" = m."version" + 1,
      "updatedAt" = now()
    WHERE (m."name", m."monitorType", m."currentMonitorStatusId", m."disableActiveMonitoring",
      m."isArchived", m."disableActiveMonitoringBecauseOfManualIncident",
      m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", m."monitorSteps",
      m."monitoringInterval", m."minimumProbeAgreement", m."customFields",
      m."monitorTemplateId", m."networkDeviceId")
      IS DISTINCT FROM (EXCLUDED."name", EXCLUDED."monitorType",
      EXCLUDED."currentMonitorStatusId", EXCLUDED."disableActiveMonitoring",
      EXCLUDED."isArchived", EXCLUDED."disableActiveMonitoringBecauseOfManualIncident",
      EXCLUDED."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
      EXCLUDED."monitorSteps", EXCLUDED."monitoringInterval", EXCLUDED."minimumProbeAgreement",
      EXCLUDED."customFields", EXCLUDED."monitorTemplateId", EXCLUDED."networkDeviceId")"#;

/// Probe `$2` added to monitor `$1` as Node adds one: in the monitor's
/// project, enabled, due now (`MonitorProbeService`); made after the one
/// added before it, so a monitor's probes read back in the order given.
const ADD_MONITOR_PROBE: &str = r#"
    INSERT INTO "MonitorProbe" ("projectId", "probeId", "monitorId", "isEnabled", "lastPingAt",
      "nextPingAt", "createdByActorType", "version", "createdAt", "updatedAt")
    SELECT m."projectId", $2, m."_id", true, now(), now(), $3, 1, clock_timestamp(),
      clock_timestamp()
    FROM "Monitor" m
    WHERE m."_id" = $1 AND NOT EXISTS (SELECT 1 FROM "MonitorProbe" mp
      WHERE mp."monitorId" = m."_id" AND mp."probeId" = $2 AND mp."deletedAt" IS NULL)"#;

/// A status event written as given, and nothing when nothing changed.
const UPSERT_TIMELINE_ROW: &str = r#"
    INSERT INTO "MonitorStatusTimeline" AS t ("_id", "projectId", "monitorId",
      "monitorStatusId", "isMonitoringOff", "startsAt", "endsAt", "statusChangeLog",
      "rootCause", "isOwnerNotified", "version", "createdByActorType", "createdAt",
      "updatedAt")
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, $11, now(), now())
    ON CONFLICT ("_id") DO UPDATE SET "monitorStatusId" = EXCLUDED."monitorStatusId",
      "isMonitoringOff" = EXCLUDED."isMonitoringOff", "startsAt" = EXCLUDED."startsAt",
      "endsAt" = EXCLUDED."endsAt", "statusChangeLog" = EXCLUDED."statusChangeLog",
      "rootCause" = EXCLUDED."rootCause", "isOwnerNotified" = EXCLUDED."isOwnerNotified",
      "version" = t."version" + 1, "updatedAt" = now()
    WHERE (t."monitorStatusId", t."isMonitoringOff", t."startsAt", t."endsAt",
      t."statusChangeLog", t."rootCause", t."isOwnerNotified")
      IS DISTINCT FROM (EXCLUDED."monitorStatusId", EXCLUDED."isMonitoringOff",
      EXCLUDED."startsAt", EXCLUDED."endsAt", EXCLUDED."statusChangeLog",
      EXCLUDED."rootCause", EXCLUDED."isOwnerNotified")"#;

/// A template change as Node's runner records one (`start`): its template's
/// name beside its ID, its settings, results and progress in their shapes.
const SELECT_TEMPLATE_CHANGE_COLS: &str = r#"SELECT "_id", "projectId", "monitorTemplateId",
    "monitorTemplateName", "status", "settings", "monitorIds", "results", "progress",
    "error", "stopRequestedAt", "networkDeviceAutoImportRuleId",
    "networkDeviceAutoImportRuleName", "retryOfChangeId", "createdAt", "startedAt", "completedAt"
    FROM "MonitorTemplateChange""#;

const UPSERT_TEMPLATE_CHANGE: &str = r#"
    INSERT INTO "MonitorTemplateChange" AS c ("_id", "projectId", "monitorTemplateId",
      "monitorTemplateName", "status", "settings", "monitorIds", "results", "progress",
      "error", "stopRequestedAt", "networkDeviceAutoImportRuleId",
      "networkDeviceAutoImportRuleName", "retryOfChangeId", "startedAt", "completedAt",
      "resumeCount", "version", "createdByActorType", "createdAt", "updatedAt")
    VALUES ($1, $2, $3,
      COALESCE($4, (SELECT "templateName" FROM "MonitorTemplate" WHERE "_id" = $3)),
      $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, 0, 1, $17, COALESCE($18, now()), now())
    ON CONFLICT ("_id") DO UPDATE SET "monitorTemplateId" = EXCLUDED."monitorTemplateId",
      "monitorTemplateName" = COALESCE(EXCLUDED."monitorTemplateName", c."monitorTemplateName"),
      "status" = EXCLUDED."status",
      "settings" = EXCLUDED."settings",
      "monitorIds" = EXCLUDED."monitorIds",
      "results" = EXCLUDED."results",
      "progress" = EXCLUDED."progress",
      "error" = EXCLUDED."error",
      "stopRequestedAt" = EXCLUDED."stopRequestedAt",
      "startedAt" = EXCLUDED."startedAt",
      "completedAt" = EXCLUDED."completedAt",
      "version" = c."version" + 1, "updatedAt" = now()"#;

/// A running capture asked to stop, the first time only
/// (`PacketCaptureService.requestStop`): no row when it is not running.
const REQUEST_PACKET_CAPTURE_STOP: &str = r#"
    UPDATE "PacketCapture" SET "stopRequestedAt" = COALESCE("stopRequestedAt", $3),
      "updatedAt" = now()
    WHERE "_id" = $1 AND "projectId" = $2 AND "status" = 'Running' AND "deletedAt" IS NULL
    RETURNING "stopRequestedAt""#;

/// Every monitor of global probe `$1` moved to global probe `$2`, the
/// oldest row of each, unless it is on `$2` already
/// (`MOVE_GLOBAL_PROBE_MONITORS_STATEMENT`): `$3` now, `$4` the master
/// administrator who asked, `$5` `MasterAdmin`.
const MOVE_GLOBAL_PROBE_MONITORS: &str = r#"
  WITH "candidates" AS (
    SELECT DISTINCT ON (mp."monitorId") mp."_id"
    FROM "MonitorProbe" mp
    WHERE mp."probeId" = $1::uuid
      AND mp."deletedAt" IS NULL
      AND mp."monitorId" IS NOT NULL
      AND NOT EXISTS (
        SELECT 1
        FROM "MonitorProbe" target_row
        WHERE target_row."monitorId" = mp."monitorId"
          AND target_row."probeId" = $2::uuid
          AND target_row."deletedAt" IS NULL
      )
    ORDER BY mp."monitorId", mp."createdAt" ASC, mp."_id" ASC
  ),
  "moved" AS (
    UPDATE "MonitorProbe" AS mp
    SET "probeId" = $2::uuid,
      "lastMonitoringLog" = '{}'::jsonb,
      "lastCheckTimes" = '{}'::jsonb,
      "lastPingAt" = $3::timestamptz,
      "nextPingAt" = $3::timestamptz,
      "updatedAt" = now(),
      "version" = mp."version" + 1,
      "lastModifiedAt" = $3::timestamptz,
      "lastModifiedByActorType" = $5::varchar,
      "lastModifiedByActorId" = NULL,
      "lastModifiedByUserId" = $4::uuid
    FROM "candidates"
    WHERE mp."_id" = "candidates"."_id"
      AND mp."probeId" = $1::uuid
      AND mp."deletedAt" IS NULL
    RETURNING mp."monitorId"::text AS "monitorId"
  ),
  "alreadyOnTarget" AS (
    SELECT COUNT(DISTINCT mp."monitorId")::int AS "count"
    FROM "MonitorProbe" mp
    WHERE mp."probeId" = $1::uuid
      AND mp."deletedAt" IS NULL
      AND mp."monitorId" IS NOT NULL
      AND EXISTS (
        SELECT 1
        FROM "MonitorProbe" target_row
        WHERE target_row."monitorId" = mp."monitorId"
          AND target_row."probeId" = $2::uuid
          AND target_row."deletedAt" IS NULL
      )
  )
  SELECT
    COALESCE((SELECT array_agg("monitorId") FROM "moved"), ARRAY[]::text[]) AS "movedMonitorIds",
    (SELECT "count" FROM "alreadyOnTarget") AS "alreadyOnTargetCount""#;

/// The monitors a global probe goes on (`MONITORS_WITHOUT_THE_PROBE`): `$1`
/// the probe, `$2` the monitor types probes check; every one not deleted and
/// not made for a network device, of a project not deleted that adds global
/// probes to new monitors, with no row of the probe yet.
macro_rules! monitors_without_the_probe {
    () => {
        r#"
    FROM "Monitor" m
    INNER JOIN "Project" p ON p."_id" = m."projectId"
    WHERE m."deletedAt" IS NULL
      AND m."monitorType" = ANY($2::text[])
      AND m."autoProvisionedNetworkDeviceId" IS NULL
      AND p."deletedAt" IS NULL
      AND p."doNotAddGlobalProbesByDefaultOnNewMonitors" = false
      AND NOT EXISTS (
        SELECT 1
        FROM "MonitorProbe" mp
        WHERE mp."monitorId" = m."_id"
          AND mp."probeId" = $1::uuid
          AND mp."deletedAt" IS NULL
      )"#
    };
}

/// How many monitors a global probe would go on
/// (`COUNT_MONITORS_FOR_GLOBAL_PROBE_STATEMENT`).
const COUNT_MONITORS_FOR_GLOBAL_PROBE: &str = concat!(
    r#"SELECT COUNT(*)::int AS "monitorCount""#,
    monitors_without_the_probe!()
);

/// A global probe added to at most `$3` of those monitors
/// (`ADD_GLOBAL_PROBE_TO_MONITORS_STATEMENT`): `$4` now, `$5` the master
/// administrator who asked, `$6` `MasterAdmin`.
const ADD_GLOBAL_PROBE_TO_MONITORS: &str = concat!(
    r#"
  WITH "monitors" AS (
    SELECT m."_id" AS "monitorId", m."projectId" AS "projectId""#,
    monitors_without_the_probe!(),
    r#"
    ORDER BY m."_id" ASC
    LIMIT $3
  )
  INSERT INTO "MonitorProbe"
    ("projectId", "probeId", "monitorId", "isEnabled", "lastPingAt",
      "nextPingAt", "createdByUserId", "createdByActorType", "version")
  SELECT "projectId", $1::uuid, "monitorId", true, $4::timestamptz,
    $4::timestamptz, $5::uuid, $6::varchar, 1
  FROM "monitors"
  RETURNING "monitorId"::text AS "monitorId""#
);

/// A monitor's own columns; its probes and labels are added after.
fn monitor_from(row: &PgRow) -> Result<MonitorRecord, sqlx::Error> {
    let monitor_type = text(row, "monitorType")?;
    Ok(MonitorRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        name: text(row, "name")?,
        is_active: monitor_type != MANUAL_MONITOR_TYPE,
        monitor_type,
        current_monitor_status_id: uuid_text(row, "currentMonitorStatusId")?.unwrap_or_default(),
        is_monitoring_off: flag(row, "disableActiveMonitoring")?,
        is_archived: flag(row, "isArchived")?,
        is_disabled_by_manual_incident: flag(
            row,
            "disableActiveMonitoringBecauseOfManualIncident",
        )?,
        is_disabled_by_scheduled_maintenance: flag(
            row,
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
        )?,
        monitor_steps: row.try_get("monitorSteps")?,
        monitoring_interval: row.try_get("monitoringInterval")?,
        minimum_probe_agreement: row.try_get("minimumProbeAgreement")?,
        custom_fields: row.try_get("customFields")?,
        monitor_template_id: uuid_text(row, "monitorTemplateId")?,
        network_device_id: uuid_text(row, "networkDeviceId")?,
        probe_ids: Vec::new(),
        suggested_cloud_resources: Vec::new(),
        label_ids: Vec::new(),
    })
}

fn timeline_row_from(row: &PgRow) -> Result<MonitorStatusTimelineRow, sqlx::Error> {
    Ok(MonitorStatusTimelineRow {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        monitor_id: row.try_get::<Uuid, _>("monitorId")?.to_string(),
        monitor_status_id: row.try_get::<Uuid, _>("monitorStatusId")?.to_string(),
        is_operational: flag(row, "isOperational")?,
        is_monitoring_off: flag(row, "isMonitoringOff")?,
        starts_at_ms: ms_of(row, "startsAt")?.unwrap_or_default(),
        ends_at_ms: ms_of(row, "endsAt")?,
        state_change_log: row.try_get("statusChangeLog")?,
        root_cause: row.try_get("rootCause")?,
        is_owner_notified: flag(row, "isOwnerNotified")?,
    })
}

fn change_from(row: &PgRow) -> Result<MonitorTemplateChangeRecord, sqlx::Error> {
    let monitor_ids: Value = row.try_get("monitorIds")?;
    let settings_val: Option<Value> = row.try_get("settings")?;
    let settings_obj = settings_val.as_ref().and_then(Value::as_object);
    let kind = settings_obj
        .and_then(|o| o.get("kind"))
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s == "link" || s == "unlink")
        .unwrap_or_else(|| "link".to_string());
    let settings = MonitorTemplateChangeSettings {
        kind,
        apply_template_settings: settings_obj
            .and_then(|o| o.get("applyTemplateSettings"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        clear_template_settings: settings_obj
            .and_then(|o| o.get("clearTemplateSettings"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        delete_template_when_done: settings_obj
            .and_then(|o| o.get("deleteTemplateWhenDone"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };
    let results_val: Option<Value> = row.try_get("results")?;
    let (results, is_template_deleted) = match results_val {
        Some(Value::Object(map)) => {
            let lines = map
                .get("lines")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let deleted = map
                .get("isTemplateDeleted")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            (lines, deleted)
        }
        Some(Value::Array(arr)) => (arr, false),
        _ => (Vec::new(), false),
    };
    Ok(MonitorTemplateChangeRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        monitor_template_id: uuid_text(row, "monitorTemplateId")?.unwrap_or_default(),
        monitor_template_name: row.try_get("monitorTemplateName")?,
        status: text(row, "status")?,
        settings,
        target_monitor_ids: monitor_ids
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        progress: row.try_get("progress")?,
        results,
        error: row.try_get("error")?,
        stop_requested_at_ms: ms_of(row, "stopRequestedAt")?,
        is_template_deleted,
        auto_import_rule_id: uuid_text(row, "networkDeviceAutoImportRuleId")?,
        auto_import_rule_name: row.try_get("networkDeviceAutoImportRuleName")?,
        retry_of_change_id: uuid_text(row, "retryOfChangeId")?,
        created_at_ms: ms_of(row, "createdAt")?,
        started_at_ms: ms_of(row, "startedAt")?,
        completed_at_ms: ms_of(row, "completedAt")?,
        retry_count: 0,
    })
}

const SELECT_PROBE_COLS: &str = r#"SELECT "_id", "projectId", "name", "description", "lastAlive",
    "iconFileId", "isGlobalProbe", "connectionStatus", "shouldAutoEnableProbeOnNewMonitors",
    "checksLateSince", "checksLastLateAt", "checksLastLateDueAt",
    "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt",
    "snmpTrapReceiver", "reportedVersion"
    FROM "Probe""#;

fn probe_from(row: &PgRow) -> Result<ProbeRecord, sqlx::Error> {
    Ok(ProbeRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: uuid_text(row, "projectId")?,
        name: text(row, "name")?,
        description: row.try_get("description")?,
        last_alive_ms: ms_of(row, "lastAlive")?,
        icon_file_id: uuid_text(row, "iconFileId")?,
        is_global_probe: flag(row, "isGlobalProbe")?,
        connection_status: text(row, "connectionStatus")?,
        should_auto_enable_probe_on_new_monitors: flag(row, "shouldAutoEnableProbeOnNewMonitors")?,
        checks_late_since_ms: ms_of(row, "checksLateSince")?,
        checks_last_late_at_ms: ms_of(row, "checksLastLateAt")?,
        checks_last_late_due_at_ms: ms_of(row, "checksLastLateDueAt")?,
        device_polls_late_since_ms: ms_of(row, "devicePollsLateSince")?,
        device_polls_last_late_at_ms: ms_of(row, "devicePollsLastLateAt")?,
        device_polls_last_late_due_at_ms: ms_of(row, "devicePollsLastLateDueAt")?,
        snmp_trap_receiver: row.try_get("snmpTrapReceiver")?,
        reported_version: row.try_get("reportedVersion")?,
        device_poll_capacity: 0,
        active_device_polls: 0,
        self_checks: Vec::new(),
        key_refusal: None,
        recent_problems: Vec::new(),
    })
}

async fn enrich_probe_from_valkey(store: &PgCoreStore, probe: &mut ProbeRecord) {
    if store.valkey.is_none() && store.cache.is_none() {
        return;
    }
    let now_ms = Utc::now().timestamp_millis();
    probe.key_refusal = probe_valkey::read_probe_key_refusal(
        store.valkey.as_ref(),
        store.cache.as_ref(),
        &probe.id,
    )
    .await;
    probe.recent_problems = probe_valkey::read_probe_recent_problems(
        store.valkey.as_ref(),
        store.cache.as_ref(),
        &probe.id,
        now_ms,
    )
    .await;
    let sc = probe_valkey::read_probe_self_checks(
        store.valkey.as_ref(),
        store.cache.as_ref(),
        &probe.id,
        now_ms,
    )
    .await;
    if let Some(arr) = sc.get("replicas").and_then(Value::as_array) {
        probe.self_checks = arr.clone();
    }
}

fn capture_from(row: &PgRow) -> Result<PacketCaptureRecord, sqlx::Error> {
    Ok(PacketCaptureRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        name: text(row, "name")?,
        interface_name: text(row, "interfaceName")?,
        bpf_filter: text(row, "bpfFilter")?,
        probe_id: uuid_text(row, "probeId")?.unwrap_or_default(),
        network_device_id: uuid_text(row, "networkDeviceId")?,
        status: text(row, "status")?,
        packet_count: unsigned(row, "packetCount")?,
        file_id: uuid_text(row, "fileId")?,
        stop_requested_at_ms: ms_of(row, "stopRequestedAt")?,
    })
}

/// Extracts the latest numeric `responseTimeInMs` from a `MonitorProbe.lastMonitoringLog` JSONB map.
fn extract_latest_response_time_ms(last_log: Option<&Value>) -> Option<f64> {
    let map = last_log?.as_object()?;
    let mut best_ts = i64::MIN;
    let mut best_rt: Option<f64> = None;
    for entry in map.values() {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let ts = obj
            .get("monitoredAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or(0);
        let rt = obj
            .get("responseTimeInMs")
            .and_then(Value::as_f64)
            .or_else(|| {
                obj.get("pingResponse")
                    .and_then(Value::as_object)
                    .and_then(|p| p.get("responseTimeInMs"))
                    .and_then(Value::as_f64)
            })
            .or_else(|| {
                obj.get("websiteResponse")
                    .and_then(Value::as_object)
                    .and_then(|w| w.get("responseTimeInMs"))
                    .and_then(Value::as_f64)
            })
            .or_else(|| {
                obj.get("portResponse")
                    .and_then(Value::as_object)
                    .and_then(|p| p.get("responseTimeInMs"))
                    .and_then(Value::as_f64)
            });
        if let Some(ms) = rt {
            if ts >= best_ts {
                best_ts = ts;
                best_rt = Some(ms);
            }
        }
    }
    best_rt
}

/// Returns the first `cloudEndpoints` entry matching any normalized hostname in `targets`.
fn match_cloud_endpoints(endpoints: Option<&Value>, targets: &HashSet<String>) -> Option<String> {
    let arr = endpoints?.as_array()?;
    for item in arr {
        let raw = match item {
            Value::String(s) => Some(s.as_str()),
            Value::Object(obj) => obj
                .get("host")
                .or_else(|| obj.get("endpoint"))
                .or_else(|| obj.get("address"))
                .or_else(|| obj.get("url"))
                .and_then(Value::as_str),
            _ => None,
        };
        let Some(endpoint) = raw else {
            continue;
        };
        let norm = normalize_cloud_endpoint_host(endpoint);
        if targets.contains(&norm) {
            return Some(endpoint.to_string());
        }
    }
    None
}

/// Writes `row` as an event of `monitor`'s timeline.
async fn write_timeline_row(
    conn: &mut PgConnection,
    monitor: Uuid,
    row: &MonitorStatusTimelineRow,
) -> Result<(), DomainError> {
    sqlx::query(UPSERT_TIMELINE_ROW)
        .bind(required_id(&row.id)?)
        .bind(required_id(&row.project_id)?)
        .bind(monitor)
        .bind(required_id(&row.monitor_status_id)?)
        .bind(row.is_monitoring_off)
        .bind(at(row.starts_at_ms))
        .bind(row.ends_at_ms.and_then(at))
        .bind(row.state_change_log.clone())
        .bind(row.root_cause.clone())
        .bind(row.is_owner_notified)
        .bind(SYSTEM_ACTOR)
        .execute(conn)
        .await
        .map_err(failed)?;
    Ok(())
}

impl PgCoreStore {
    /// The monitors `rows` hold, each with its probes, oldest first, and its
    /// labels.
    async fn monitors_from(&self, rows: Vec<PgRow>) -> Result<Vec<MonitorRecord>, DomainError> {
        let mut monitors = rows
            .iter()
            .map(monitor_from)
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        let ids: Vec<Uuid> = monitors.iter().filter_map(|m| id_of(&m.id)).collect();
        let probes: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "monitorId", "probeId" FROM "MonitorProbe"
               WHERE "monitorId" = ANY($1) AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let labels: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "monitorId", "labelId" FROM "MonitorLabel" WHERE "monitorId" = ANY($1)
               ORDER BY "labelId""#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut probes_of: HashMap<String, Vec<String>> = HashMap::new();
        for (monitor, probe) in probes {
            probes_of
                .entry(monitor.to_string())
                .or_default()
                .push(probe.to_string());
        }
        let mut labels_of: HashMap<String, Vec<String>> = HashMap::new();
        for (monitor, label) in labels {
            labels_of
                .entry(monitor.to_string())
                .or_default()
                .push(label.to_string());
        }
        for monitor in &mut monitors {
            monitor.probe_ids = probes_of.remove(&monitor.id).unwrap_or_default();
            monitor.label_ids = labels_of.remove(&monitor.id).unwrap_or_default();
        }
        Ok(monitors)
    }

    /// The IDs `statement` picks for `id`, as text.
    async fn ids_for(&self, statement: &str, id: Uuid) -> Result<Vec<String>, DomainError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(statement))
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        Ok(ids.into_iter().map(|id| id.to_string()).collect())
    }
}

#[async_trait]
impl MonitorStore for PgCoreStore {
    async fn get_monitor(&self, id: &str) -> Result<Option<MonitorRecord>, DomainError> {
        let rows = sqlx::query(monitors_where!(r#""_id" = $1"#))
            .bind(id_of(id))
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        Ok(self.monitors_from(rows).await?.pop())
    }

    async fn list_monitors_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let rows = sqlx::query(monitors_where!(r#""projectId" = $1"#))
            .bind(id_of(project_id))
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        self.monitors_from(rows).await
    }

    async fn count_active_monitors(&self, project_id: &str) -> Result<u64, DomainError> {
        // `ActiveMonitorLimit.COUNT_STATEMENT`.
        let count: i32 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::int AS "count" FROM "Monitor" WHERE "projectId" = $1 AND "monitorType" <> $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(project_id))
        .bind(MANUAL_MONITOR_TYPE)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn upsert_monitor(&self, monitor: MonitorRecord) -> Result<(), DomainError> {
        let id = required_id(&monitor.id)?;
        let project = required_id(&monitor.project_id)?;
        let status = required_id(&monitor.current_monitor_status_id)?;
        let template = optional_id(monitor.monitor_template_id.as_deref())?;
        let device = optional_id(monitor.network_device_id.as_deref())?;
        let probes = required_ids(&monitor.probe_ids)?;
        let labels = required_ids(&monitor.label_ids)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(UPSERT_MONITOR)
            .bind(id)
            .bind(project)
            .bind(&monitor.name)
            .bind(ou_db_pg::Slug::get_slug(&monitor.name, Some(100)))
            .bind(&monitor.monitor_type)
            .bind(status)
            .bind(monitor.is_monitoring_off)
            .bind(monitor.is_archived)
            .bind(monitor.is_disabled_by_manual_incident)
            .bind(monitor.is_disabled_by_scheduled_maintenance)
            .bind(monitor.monitor_steps.clone())
            .bind(monitor.monitoring_interval.clone())
            .bind(monitor.minimum_probe_agreement)
            .bind(monitor.custom_fields.clone())
            .bind(template)
            .bind(device)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        sqlx::query(
            r#"DELETE FROM "MonitorProbe" WHERE "monitorId" = $1 AND NOT ("probeId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&probes)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        for probe in &probes {
            sqlx::query(ADD_MONITOR_PROBE)
                .bind(id)
                .bind(probe)
                .bind(SYSTEM_ACTOR)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
        }
        sqlx::query(
            r#"DELETE FROM "MonitorLabel" WHERE "monitorId" = $1 AND NOT ("labelId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&labels)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId")
               SELECT $1, l FROM unnest($2::uuid[]) AS l ON CONFLICT DO NOTHING"#,
        )
        .bind(id)
        .bind(&labels)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    async fn get_monitor_status(
        &self,
        project_id: &str,
        status_id: &str,
    ) -> Result<Option<MonitorStatusRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "color", "isOperationalState",
               "isOfflineState", "priority" FROM "MonitorStatus"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(status_id))
        .bind(id_of(project_id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.map(|row| {
            Ok(MonitorStatusRecord {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
                name: text(&row, "name")?,
                color: text(&row, "color")?,
                is_operational_state: flag(&row, "isOperationalState")?,
                is_offline_state: flag(&row, "isOfflineState")?,
                priority: i64::from(row.try_get::<i32, _>("priority")?),
            })
        })
        .transpose()
        .map_err(failed)
    }

    async fn list_monitor_statuses(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorStatusRecord>, DomainError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "color", "isOperationalState",
               "isOfflineState", "priority" FROM "MonitorStatus"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "priority" ASC, "_id" ASC"#,
        )
        .bind(id_of(project_id))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|row| {
                Ok(MonitorStatusRecord {
                    id: row.try_get::<Uuid, _>("_id")?.to_string(),
                    project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
                    name: text(row, "name")?,
                    color: text(row, "color")?,
                    is_operational_state: flag(row, "isOperationalState")?,
                    is_offline_state: flag(row, "isOfflineState")?,
                    priority: i64::from(row.try_get::<i32, _>("priority")?),
                })
            })
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn check_caller_can_read_monitor_timeline(
        &self,
        project_id: &str,
        monitor_id: &str,
        props: &InteractionProps,
    ) -> Result<bool, DomainError> {
        if props.is_root || props.is_master_admin {
            return Ok(true);
        }
        let (Some(pid), Some(mid)) = (id_of(project_id), id_of(monitor_id)) else {
            return Ok(true);
        };
        let has_rows: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                SELECT 1 FROM "MonitorStatusTimeline"
                WHERE "projectId" = $1 AND "monitorId" = $2 AND "deletedAt" IS NULL
            )"#,
        )
        .bind(pid)
        .bind(mid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        if !has_rows {
            return Ok(true);
        }
        let Some(table) = find_table("MonitorStatusTimeline") else {
            return Ok(true);
        };
        let enriched = enrich_props_for_project(&self.pool, props, project_id).await?;
        let executor = Arc::new(SqlxPgExecutor::new(self.pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::default());
        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(pid.to_string()));
        query.insert("monitorId".to_string(), Value::String(mid.to_string()));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        match service
            .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
            .await
        {
            Ok(res) => Ok(!res.rows.is_empty()),
            Err(err) if is_access_refusal(&err) => Ok(false),
            Err(err) => Err(DomainError::Internal(format!(
                "checking MonitorStatusTimeline caller read scope: {err}"
            ))),
        }
    }

    async fn find_series_open_records(
        &self,
        project_id: &str,
        monitor_id: &str,
        kind: &str,
        fingerprints: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<SeriesOpenRecord>, DomainError> {
        if fingerprints.is_empty() {
            return Ok(Vec::new());
        }
        let (Some(pid), Some(mid)) = (id_of(project_id), id_of(monitor_id)) else {
            return Ok(Vec::new());
        };
        let fp_set: HashSet<&str> = fingerprints.iter().map(String::as_str).collect();
        let (table_name, candidate_rows): (&str, Vec<(Uuid, i64, Option<String>, Option<Value>)>) =
            if kind == "Incident" {
                let first_resolved: Option<i16> = sqlx::query_scalar(
                    r#"SELECT "order" FROM "IncidentState"
                       WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
                       ORDER BY "order" ASC LIMIT 1"#,
                )
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed)?;
                let open_states: Vec<Uuid> = if let Some(order) = first_resolved {
                    sqlx::query_scalar(
                        r#"SELECT "_id" FROM "IncidentState"
                           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "order" < $2"#,
                    )
                    .bind(pid)
                    .bind(order)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(failed)?
                } else {
                    sqlx::query_scalar(
                        r#"SELECT "_id" FROM "IncidentState"
                           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isResolvedState", false) = false"#,
                    )
                    .bind(pid)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(failed)?
                };
                if open_states.is_empty() {
                    return Ok(Vec::new());
                }
                let rows = sqlx::query(
                    r#"SELECT i."_id", COALESCE(i."incidentNumber", 0)::bigint AS "num",
                              i."seriesFingerprint", i."rolledUpSeriesFingerprints"
                       FROM "Incident" i
                       INNER JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
                       WHERE i."projectId" = $1
                         AND im."monitorId" = $2
                         AND i."deletedAt" IS NULL
                         AND i."currentIncidentStateId" = ANY($3)
                         AND (
                           i."seriesFingerprint" = ANY($4)
                           OR (i."rolledUpSeriesFingerprints" IS NOT NULL
                               AND jsonb_typeof(i."rolledUpSeriesFingerprints") = 'array'
                               AND EXISTS (
                                 SELECT 1 FROM jsonb_array_elements_text(i."rolledUpSeriesFingerprints") elem
                                 WHERE elem = ANY($4)
                               ))
                         )
                       ORDER BY i."createdAt" DESC, i."_id" ASC
                       LIMIT 200"#,
                )
                .bind(pid)
                .bind(mid)
                .bind(&open_states)
                .bind(fingerprints)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
                let parsed = rows
                    .iter()
                    .map(|r| {
                        Ok((
                            r.try_get::<Uuid, _>("_id")?,
                            r.try_get::<i64, _>("num")?,
                            r.try_get::<Option<String>, _>("seriesFingerprint")?,
                            r.try_get::<Option<Value>, _>("rolledUpSeriesFingerprints")?,
                        ))
                    })
                    .collect::<Result<Vec<_>, sqlx::Error>>()
                    .map_err(failed)?;
                ("Incident", parsed)
            } else {
                let first_resolved: Option<i16> = sqlx::query_scalar(
                    r#"SELECT "order" FROM "AlertState"
                       WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
                       ORDER BY "order" ASC LIMIT 1"#,
                )
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed)?;
                let open_states: Vec<Uuid> = if let Some(order) = first_resolved {
                    sqlx::query_scalar(
                        r#"SELECT "_id" FROM "AlertState"
                           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "order" < $2"#,
                    )
                    .bind(pid)
                    .bind(order)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(failed)?
                } else {
                    sqlx::query_scalar(
                        r#"SELECT "_id" FROM "AlertState"
                           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isResolvedState", false) = false"#,
                    )
                    .bind(pid)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(failed)?
                };
                if open_states.is_empty() {
                    return Ok(Vec::new());
                }
                let rows = sqlx::query(
                    r#"SELECT a."_id", COALESCE(a."alertNumber", 0)::bigint AS "num",
                              a."seriesFingerprint", a."rolledUpSeriesFingerprints"
                       FROM "Alert" a
                       WHERE a."projectId" = $1
                         AND a."monitorId" = $2
                         AND a."deletedAt" IS NULL
                         AND a."currentAlertStateId" = ANY($3)
                         AND (
                           a."seriesFingerprint" = ANY($4)
                           OR (a."rolledUpSeriesFingerprints" IS NOT NULL
                               AND jsonb_typeof(a."rolledUpSeriesFingerprints") = 'array'
                               AND EXISTS (
                                 SELECT 1 FROM jsonb_array_elements_text(a."rolledUpSeriesFingerprints") elem
                                 WHERE elem = ANY($4)
                               ))
                         )
                       ORDER BY a."createdAt" DESC, a."_id" ASC
                       LIMIT 200"#,
                )
                .bind(pid)
                .bind(mid)
                .bind(&open_states)
                .bind(fingerprints)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
                let parsed = rows
                    .iter()
                    .map(|r| {
                        Ok((
                            r.try_get::<Uuid, _>("_id")?,
                            r.try_get::<i64, _>("num")?,
                            r.try_get::<Option<String>, _>("seriesFingerprint")?,
                            r.try_get::<Option<Value>, _>("rolledUpSeriesFingerprints")?,
                        ))
                    })
                    .collect::<Result<Vec<_>, sqlx::Error>>()
                    .map_err(failed)?;
                ("Alert", parsed)
            };

        if candidate_rows.is_empty() {
            return Ok(Vec::new());
        }

        // Filter candidate IDs through caller's PgService::find_by so private/label/owned RBAC applies.
        let readable_ids: HashSet<String> = if props.is_root || props.is_master_admin {
            candidate_rows
                .iter()
                .map(|(id, _, _, _)| id.to_string())
                .collect()
        } else if let Some(table) = find_table(table_name) {
            let enriched = enrich_props_for_project(&self.pool, props, project_id).await?;
            let executor = Arc::new(SqlxPgExecutor::new(self.pool.clone(), None));
            let service = PgService::new(executor, PgServiceConfig::default());
            let id_values: Vec<Value> = candidate_rows
                .iter()
                .map(|(id, _, _, _)| Value::String(id.to_string()))
                .collect();
            let mut query = Map::new();
            query.insert("projectId".to_string(), Value::String(pid.to_string()));
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": id_values }),
            );
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            match service
                .find_by(
                    table,
                    query,
                    Some(&select),
                    None,
                    0,
                    u32::try_from(candidate_rows.len()).unwrap_or(200),
                    &enriched,
                    false,
                )
                .await
            {
                Ok(res) => res
                    .rows
                    .iter()
                    .filter_map(|r| extract_row_uuid(r.get("_id")))
                    .collect(),
                Err(err) if is_access_refusal(&err) => HashSet::new(),
                Err(err) => {
                    return Err(DomainError::Internal(format!(
                        "filtering readable {table_name} rows: {err}"
                    )));
                }
            }
        } else {
            HashSet::new()
        };

        let mut out = Vec::new();
        for (id, number, primary_fp, rolled_up) in candidate_rows {
            let id_str = id.to_string();
            if !readable_ids.contains(&id_str) {
                continue;
            }
            let mut matched = Vec::new();
            if let Some(fp) = primary_fp {
                if fp_set.contains(fp.as_str()) {
                    matched.push(fp);
                }
            }
            if let Some(Value::Array(arr)) = rolled_up {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        if fp_set.contains(s) && !matched.iter().any(|existing| existing == s) {
                            matched.push(s.to_string());
                        }
                    }
                }
            }
            if !matched.is_empty() {
                out.push(SeriesOpenRecord {
                    id: id_str,
                    number,
                    fingerprints: matched,
                });
            }
        }
        Ok(out)
    }

    async fn list_monitor_probe_telemetry(
        &self,
        project_id: &str,
        monitor_ids: &[String],
    ) -> Result<Vec<MonitorProbeTelemetry>, DomainError> {
        if monitor_ids.is_empty() {
            return Ok(Vec::new());
        }
        let Some(pid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let mids: Vec<Uuid> = monitor_ids.iter().filter_map(|s| id_of(s)).collect();
        let type_rows = sqlx::query(
            r#"SELECT "_id", "monitorType" FROM "Monitor"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&mids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut monitor_types: HashMap<String, String> = HashMap::new();
        for row in &type_rows {
            let id = row.try_get::<Uuid, _>("_id").map_err(failed)?.to_string();
            let mtype = text(row, "monitorType").map_err(failed)?;
            monitor_types.insert(id, mtype);
        }

        let probe_rows = sqlx::query(
            r#"SELECT "monitorId", "isEnabled", "lastPingAt", "lastCheckTimes", "lastMonitoringLog"
               FROM "MonitorProbe"
               WHERE "projectId" = $1 AND "monitorId" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&mids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut best: HashMap<String, (bool, Option<i64>, Option<f64>)> = HashMap::new();
        for row in &probe_rows {
            let mid = row
                .try_get::<Uuid, _>("monitorId")
                .map_err(failed)?
                .to_string();
            let is_enabled = flag(row, "isEnabled").map_err(failed)?;
            let last_ping_ms = ms_of(row, "lastPingAt").map_err(failed)?;
            let last_check_times: Option<Value> = row.try_get("lastCheckTimes").map_err(failed)?;
            let last_log: Option<Value> = row.try_get("lastMonitoringLog").map_err(failed)?;

            let mut checked_ms = last_ping_ms;
            if let Some(Value::Object(map)) = &last_check_times {
                for v in map.values() {
                    let parsed = v
                        .as_str()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.timestamp_millis())
                        .or_else(|| v.as_i64());
                    if let Some(ts) = parsed {
                        if checked_ms.is_none_or(|cur| ts > cur) {
                            checked_ms = Some(ts);
                        }
                    }
                }
            }

            let is_synthetic = monitor_types
                .get(&mid)
                .is_some_and(|t| t == "Synthetic Monitor" || t == "SyntheticMonitor");
            let response_ms = if is_synthetic {
                None
            } else {
                extract_latest_response_time_ms(last_log.as_ref())
            };

            let replace = match best.get(&mid) {
                None => true,
                Some((prev_enabled, prev_ms, _)) => {
                    if is_enabled != *prev_enabled {
                        is_enabled
                    } else {
                        checked_ms.unwrap_or(i64::MIN) > prev_ms.unwrap_or(i64::MIN)
                    }
                }
            };
            if replace {
                best.insert(mid, (is_enabled, checked_ms, response_ms));
            }
        }

        Ok(monitor_ids
            .iter()
            .map(|id| {
                let norm = id.to_ascii_lowercase();
                let (_, last_checked_at_ms, response_time_in_ms) =
                    best.get(&norm).copied().unwrap_or((false, None, None));
                MonitorProbeTelemetry {
                    monitor_id: norm,
                    last_checked_at_ms,
                    response_time_in_ms,
                }
            })
            .collect())
    }

    async fn suggest_cloud_resources_for_monitor(
        &self,
        project_id: &str,
        monitor_id: &str,
        hosts: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<CloudEndpointSuggestion>, DomainError> {
        if hosts.is_empty() {
            return Ok(Vec::new());
        }
        let (Some(pid), Some(mid)) = (id_of(project_id), id_of(monitor_id)) else {
            return Ok(Vec::new());
        };
        let normalized_hosts: HashSet<String> = hosts
            .iter()
            .map(|h| normalize_cloud_endpoint_host(h))
            .filter(|h| !h.is_empty())
            .collect();
        if normalized_hosts.is_empty() {
            return Ok(Vec::new());
        }

        let linked_ids: HashSet<String> = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "cloudResourceId" FROM "MonitorCloudResource" WHERE "monitorId" = $1"#,
        )
        .bind(mid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?
        .into_iter()
        .map(|u| u.to_string())
        .collect();

        let Some(table) = find_table("CloudResource") else {
            return Ok(Vec::new());
        };
        let enriched = enrich_props_for_project(&self.pool, props, project_id).await?;
        let executor = Arc::new(SqlxPgExecutor::new(self.pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::default());
        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(pid.to_string()));
        query.insert("isArchived".to_string(), Value::Bool(false));
        let mut select = Map::new();
        for col in [
            "_id",
            "name",
            "cloudResourceType",
            "cloudProvider",
            "cloudEndpoints",
        ] {
            select.insert(col.to_string(), Value::Bool(true));
        }
        let rows = match service
            .find_by(table, query, Some(&select), None, 0, 1000, &enriched, false)
            .await
        {
            Ok(res) => res.rows,
            Err(err) if is_access_refusal(&err) => return Ok(Vec::new()),
            Err(err) => {
                return Err(DomainError::Internal(format!(
                    "reading CloudResource for suggestions: {err}"
                )));
            }
        };

        let mut suggestions = Vec::new();
        for row in rows {
            let Some(cid) = extract_row_uuid(row.get("_id")) else {
                continue;
            };
            if linked_ids.contains(&cid) {
                continue;
            }
            let endpoints = row.get("cloudEndpoints");
            let Some(matched_endpoint) = match_cloud_endpoints(endpoints, &normalized_hosts) else {
                continue;
            };
            suggestions.push(CloudEndpointSuggestion {
                cloud_resource_id: cid,
                name: row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                resource_type: row
                    .get("cloudResourceType")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                provider: row
                    .get("cloudProvider")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                endpoint: matched_endpoint,
                via: None,
            });
        }
        Ok(suggestions)
    }

    async fn list_template_blocking_references(
        &self,
        project_id: &str,
        template_id: &str,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let (Some(pid), Some(tid)) = (id_of(project_id), id_of(template_id)) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let policies: Vec<String> = sqlx::query_scalar(
            r#"SELECT COALESCE("name", '')::text FROM "NetworkAlertPolicy"
               WHERE "projectId" = $1 AND "monitorTemplateId" = $2 AND "deletedAt" IS NULL
               ORDER BY "name" ASC"#,
        )
        .bind(pid)
        .bind(tid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let rules: Vec<String> = sqlx::query_scalar(
            r#"SELECT COALESCE("name", '')::text FROM "NetworkDeviceAutoImportRule"
               WHERE "projectId" = $1 AND "monitorTemplateId" = $2 AND "deletedAt" IS NULL
               ORDER BY "name" ASC"#,
        )
        .bind(pid)
        .bind(tid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok((policies, rules))
    }

    async fn get_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Option<AutoImportRuleRecord>, DomainError> {
        let (Some(pid), Some(rid)) = (id_of(project_id), id_of(rule_id)) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT r."_id", r."projectId", r."name", r."isExclusion", r."monitorTemplateId",
                      t."templateName", t."monitorType"
               FROM "NetworkDeviceAutoImportRule" r
               LEFT JOIN "MonitorTemplate" t ON t."_id" = r."monitorTemplateId" AND t."deletedAt" IS NULL
               WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        )
        .bind(rid)
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(AutoImportRuleRecord {
            id: row.try_get::<Uuid, _>("_id").map_err(failed)?.to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed)?
                .to_string(),
            name: text(&row, "name").map_err(failed)?,
            is_exclusion: flag(&row, "isExclusion").map_err(failed)?,
            monitor_template_id: uuid_text(&row, "monitorTemplateId").map_err(failed)?,
            monitor_template_name: row.try_get("templateName").map_err(failed)?,
            monitor_type: row.try_get("monitorType").map_err(failed)?,
            monitor_ids: Vec::new(),
        }))
    }

    async fn list_monitors_for_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let Some(rule) = self.get_auto_import_rule(project_id, rule_id).await? else {
            return Ok(Vec::new());
        };
        if rule.is_exclusion {
            return Ok(Vec::new());
        }
        let Some(tid) = rule.monitor_template_id.as_deref().and_then(id_of) else {
            return Ok(Vec::new());
        };
        let Some(pid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(monitors_where!(
            r#""projectId" = $1 AND "monitorTemplateId" = $2 AND "autoProvisionedNetworkDeviceId" IS NOT NULL AND "networkAlertPolicyId" IS NULL"#
        ))
        .bind(pid)
        .bind(tid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        self.monitors_from(rows).await
    }

    async fn list_monitor_timeline(
        &self,
        monitor_id: &str,
    ) -> Result<Vec<MonitorStatusTimelineRow>, DomainError> {
        let rows = sqlx::query(timeline_of_monitor!(
            r#"COALESCE(t."startsAt", t."createdAt"), t."createdAt", t."_id""#
        ))
        .bind(id_of(monitor_id))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(timeline_row_from)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn save_monitor_timeline(
        &self,
        monitor_id: &str,
        rows: Vec<MonitorStatusTimelineRow>,
    ) -> Result<(), DomainError> {
        let monitor = required_id(monitor_id)?;
        let kept = rows
            .iter()
            .map(|row| required_id(&row.id))
            .collect::<Result<Vec<_>, _>>()?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(
            r#"DELETE FROM "MonitorStatusTimeline" WHERE "monitorId" = $1
               AND NOT ("_id" = ANY($2))"#,
        )
        .bind(monitor)
        .bind(&kept)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        for row in &rows {
            write_timeline_row(&mut tx, monitor, row).await?;
        }
        tx.commit().await.map_err(failed)
    }

    async fn set_current_monitor_status(
        &self,
        monitor_id: &str,
        status_id: &str,
    ) -> Result<(), DomainError> {
        let status = required_id(status_id)?;
        sqlx::query(
            r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $2, "version" = "version" + 1,
               "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               AND "currentMonitorStatusId" IS DISTINCT FROM $2"#,
        )
        .bind(id_of(monitor_id))
        .bind(status)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn latest_monitor_timeline_row(
        &self,
        monitor_id: &str,
    ) -> Result<Option<MonitorStatusTimelineRow>, DomainError> {
        let row = sqlx::query(timeline_of_monitor!(
            r#"COALESCE(t."startsAt", t."createdAt") DESC, t."createdAt" DESC, t."_id" DESC
               LIMIT 1"#
        ))
        .bind(id_of(monitor_id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.as_ref()
            .map(timeline_row_from)
            .transpose()
            .map_err(failed)
    }

    async fn append_monitor_timeline_row(
        &self,
        ends: Option<&str>,
        row: MonitorStatusTimelineRow,
    ) -> Result<(), DomainError> {
        let monitor = required_id(&row.monitor_id)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(
            r#"UPDATE "MonitorStatusTimeline" SET "endsAt" = $2, "version" = "version" + 1,
               "updatedAt" = now() WHERE "_id" = $1 AND "monitorId" = $3"#,
        )
        .bind(ends.and_then(id_of))
        .bind(at(row.starts_at_ms))
        .bind(monitor)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        write_timeline_row(&mut tx, monitor, &row).await?;
        tx.commit().await.map_err(failed)
    }

    async fn get_monitor_template(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "templateName", "monitorType", "monitorSteps",
                      "monitoringInterval", "minimumProbeAgreement", "customFields"
               FROM "MonitorTemplate"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        Ok(Some(MonitorTemplateRecord {
            id: id.to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed)?
                .to_string(),
            name: text(&row, "templateName").map_err(failed)?,
            monitor_type: text(&row, "monitorType").map_err(failed)?,
            monitor_steps: row.try_get("monitorSteps").map_err(failed)?,
            monitoring_interval: row.try_get("monitoringInterval").map_err(failed)?,
            minimum_probe_agreement: row.try_get("minimumProbeAgreement").map_err(failed)?,
            custom_fields: row.try_get("customFields").map_err(failed)?,
            linked_monitor_ids: self
                .ids_for(
                    r#"SELECT "_id" FROM "Monitor" WHERE "monitorTemplateId" = $1
                       AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
                    id,
                )
                .await?,
            last_synced_at_ms: None,
            label_ids: self
                .ids_for(
                    r#"SELECT "labelId" FROM "MonitorTemplateLabel"
                       WHERE "monitorTemplateId" = $1 ORDER BY "labelId""#,
                    id,
                )
                .await?,
        }))
    }

    async fn upsert_monitor_template(
        &self,
        template: MonitorTemplateRecord,
    ) -> Result<(), DomainError> {
        let id = required_id(&template.id)?;
        let labels = required_ids(&template.label_ids)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(
            r#"UPDATE "MonitorTemplate" SET "templateName" = $2,
                "monitorSteps" = COALESCE($3, "monitorSteps"),
                "monitoringInterval" = COALESCE($4, "monitoringInterval"),
                "minimumProbeAgreement" = COALESCE($5, "minimumProbeAgreement"),
                "customFields" = COALESCE($6, "customFields"),
                "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1
                 AND ("templateName", "monitorSteps", "monitoringInterval", "minimumProbeAgreement", "customFields")
                   IS DISTINCT FROM ($2, COALESCE($3, "monitorSteps"), COALESCE($4, "monitoringInterval"),
                     COALESCE($5, "minimumProbeAgreement"), COALESCE($6, "customFields"))"#,
        )
        .bind(id)
        .bind(&template.name)
        .bind(template.monitor_steps.clone())
        .bind(template.monitoring_interval.clone())
        .bind(template.minimum_probe_agreement)
        .bind(template.custom_fields.clone())
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            r#"DELETE FROM "MonitorTemplateLabel" WHERE "monitorTemplateId" = $1
               AND NOT ("labelId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&labels)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplateLabel" ("monitorTemplateId", "labelId")
               SELECT $1, l FROM unnest($2::uuid[]) AS l ON CONFLICT DO NOTHING"#,
        )
        .bind(id)
        .bind(&labels)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    async fn get_monitor_template_change(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError> {
        let query =
            format!(r#"{SELECT_TEMPLATE_CHANGE_COLS} WHERE "_id" = $1 AND "deletedAt" IS NULL"#);
        let row = sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
            .bind(id_of(id))
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.as_ref().map(change_from).transpose().map_err(failed)
    }

    async fn list_monitor_template_changes(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError> {
        let query = format!(
            r#"{SELECT_TEMPLATE_CHANGE_COLS} WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" DESC"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
            .bind(id_of(project_id))
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        rows.iter()
            .map(change_from)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn upsert_monitor_template_change(
        &self,
        change: MonitorTemplateChangeRecord,
    ) -> Result<(), DomainError> {
        let id = required_id(&change.id)?;
        let project = required_id(&change.project_id)?;
        let template = optional_id(
            (!change.monitor_template_id.is_empty()).then_some(change.monitor_template_id.as_str()),
        )?;
        let auto_import_rule_id = optional_id(change.auto_import_rule_id.as_deref())?;
        let retry_of_change_id = optional_id(change.retry_of_change_id.as_deref())?;
        let settings_json = json!({
            "kind": change.settings.kind.to_ascii_lowercase(),
            "applyTemplateSettings": change.settings.apply_template_settings,
            "clearTemplateSettings": change.settings.clear_template_settings,
            "deleteTemplateWhenDone": change.settings.delete_template_when_done,
        });
        let results_json = json!({
            "processedCount": change.results.len(),
            "lines": change.results,
            "isTemplateDeleted": change.is_template_deleted,
        });
        let progress_json = change.progress.clone().unwrap_or_else(|| {
            json!({
                "total": change.target_monitor_ids.len(),
                "processed": 0,
                "changed": 0,
                "unchanged": 0,
                "skipped": 0,
                "failed": 0,
                "notReached": 0,
                "resolvedIncidents": 0,
                "resolvedAlerts": 0,
            })
        });
        sqlx::query(UPSERT_TEMPLATE_CHANGE)
            .bind(id)
            .bind(project)
            .bind(template)
            .bind(change.monitor_template_name.clone())
            .bind(&change.status)
            .bind(settings_json)
            .bind(Value::from(change.target_monitor_ids.clone()))
            .bind(results_json)
            .bind(progress_json)
            .bind(change.error.clone())
            .bind(change.stop_requested_at_ms.and_then(at))
            .bind(auto_import_rule_id)
            .bind(change.auto_import_rule_name.clone())
            .bind(retry_of_change_id)
            .bind(change.started_at_ms.and_then(at))
            .bind(change.completed_at_ms.and_then(at))
            .bind(SYSTEM_ACTOR)
            .bind(change.created_at_ms.and_then(at))
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn get_monitor_group(&self, id: &str) -> Result<Option<MonitorGroupRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "name" FROM "MonitorGroup"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        Ok(Some(MonitorGroupRecord {
            id: id.to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed)?
                .to_string(),
            name: text(&row, "name").map_err(failed)?,
            monitor_ids: self
                .ids_for(
                    r#"SELECT "monitorId" FROM "MonitorGroupResource"
                       WHERE "monitorGroupId" = $1 AND "deletedAt" IS NULL
                       ORDER BY "createdAt", "_id""#,
                    id,
                )
                .await?,
            label_ids: self
                .ids_for(
                    r#"SELECT "labelId" FROM "MonitorGroupLabel" WHERE "monitorGroupId" = $1
                       ORDER BY "labelId""#,
                    id,
                )
                .await?,
        }))
    }

    async fn get_probe(&self, id: &str) -> Result<Option<ProbeRecord>, DomainError> {
        let query = format!(r#"{SELECT_PROBE_COLS} WHERE "_id" = $1 AND "deletedAt" IS NULL"#);
        let row = sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
            .bind(id_of(id))
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(mut probe) = row.as_ref().map(probe_from).transpose().map_err(failed)? else {
            return Ok(None);
        };
        enrich_probe_from_valkey(self, &mut probe).await;
        Ok(Some(probe))
    }

    async fn list_probes(&self) -> Result<Vec<ProbeRecord>, DomainError> {
        let query =
            format!(r#"{SELECT_PROBE_COLS} WHERE "deletedAt" IS NULL ORDER BY "createdAt", "_id""#);
        let rows = sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        let mut probes: Vec<ProbeRecord> = rows
            .iter()
            .map(probe_from)
            .collect::<Result<_, _>>()
            .map_err(failed)?;
        for probe in &mut probes {
            enrich_probe_from_valkey(self, probe).await;
        }
        Ok(probes)
    }

    async fn list_global_runners(&self) -> Result<Vec<GlobalRunnerRecord>, DomainError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "description", "lastAlive", "canRunRunbooks",
                      "isGlobalRunner", "canRunCodeFixes", "takesCodeFixes", "agentVersion"
               FROM "Runner"
               WHERE "isGlobalRunner" = TRUE AND "deletedAt" IS NULL
               ORDER BY "name" ASC"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|row| {
                Ok(GlobalRunnerRecord {
                    id: row.try_get::<Uuid, _>("_id")?.to_string(),
                    name: text(row, "name")?,
                    description: row.try_get("description")?,
                    last_alive_ms: ms_of(row, "lastAlive")?,
                    can_run_runbooks: row
                        .try_get::<Option<bool>, _>("canRunRunbooks")?
                        .unwrap_or(true),
                    is_global_runner: flag(row, "isGlobalRunner")?,
                    can_run_code_fixes: row.try_get("canRunCodeFixes")?,
                    takes_code_fixes: row.try_get("takesCodeFixes")?,
                    agent_version: row.try_get("agentVersion")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(failed)
    }

    async fn get_probe_device_poll_demand(
        &self,
        probe_id: &str,
    ) -> Result<(u64, f64), DomainError> {
        let Some(pid) = id_of(probe_id) else {
            return Ok((0, 0.0));
        };
        let row = sqlx::query(
            r#"SELECT COUNT(*)::bigint AS "cnt",
                      COALESCE(SUM(1.0 / GREATEST(COALESCE(NULLIF("pollingIntervalInMinutes", 0), 5), 1)), 0.0)::double precision AS "due"
               FROM "NetworkDevice"
               WHERE "probeId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", false) = false
                 AND COALESCE("isPollingEnabled", true) = true"#,
        )
        .bind(pid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        let cnt: i64 = row.try_get("cnt").map_err(failed)?;
        let due: f64 = row.try_get("due").map_err(failed)?;
        Ok((u64::try_from(cnt.max(0)).unwrap_or(0), due.max(0.0)))
    }

    async fn get_packet_capture(
        &self,
        project_id: &str,
        capture_id: &str,
    ) -> Result<Option<PacketCaptureRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "interfaceName", "bpfFilter", "probeId",
               "networkDeviceId", "status", "packetCount", "fileId", "stopRequestedAt"
               FROM "PacketCapture"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(capture_id))
        .bind(id_of(project_id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.as_ref().map(capture_from).transpose().map_err(failed)
    }

    async fn record_audit_log(&self, entry: AuditLogEntry) -> Result<u64, DomainError> {
        let sequence = self
            .audited
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        if let Some(audit) = &self.audit {
            let (table, operation) = entry
                .action
                .split_once('.')
                .unwrap_or((entry.action.as_str(), ""));
            let by_person = matches!(entry.actor_type.as_str(), "User" | "MasterAdmin");
            audit
                .emit_audit(AuditEvent {
                    table_name: table.to_string(),
                    operation: operation.to_ascii_lowercase(),
                    record_id: entry.item_id.clone(),
                    tenant_id: Some(entry.project_id.clone()),
                    user_id: entry.actor_id.clone().filter(|_| by_person),
                    actor_type: entry.actor_type.clone(),
                    actor_id: entry.actor_id.clone(),
                    api_key_name: None,
                    mcp_client_name: None,
                    workflow_name: None,
                })
                .await;
        }
        Ok(sequence)
    }

    async fn list_audit_logs(&self) -> Result<Vec<AuditLogEntry>, DomainError> {
        Ok(Vec::new())
    }

    async fn move_global_probe_monitors(
        &self,
        from: &str,
        to: &str,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<GlobalProbeMove, DomainError> {
        let from = required_id(from)?;
        let to = required_id(to)?;
        let by_user = optional_id(by_user)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(GLOBAL_PROBE_MOVE_LOCK_STATEMENT)
            .bind(GLOBAL_PROBE_MOVE_LOCK_KEY)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let row = sqlx::query(MOVE_GLOBAL_PROBE_MONITORS)
            .bind(from)
            .bind(to)
            .bind(at(at_ms))
            .bind(by_user)
            .bind(MASTER_ADMIN_ACTOR)
            .fetch_one(&mut *tx)
            .await
            .map_err(failed)?;
        let moved = GlobalProbeMove {
            moved_monitor_ids: row.try_get("movedMonitorIds").map_err(failed)?,
            already_on_target: unsigned(&row, "alreadyOnTargetCount").map_err(failed)?,
        };
        tx.commit().await.map_err(failed)?;
        Ok(moved)
    }

    async fn count_monitors_without_probe(
        &self,
        probe: &str,
        monitor_types: &[&str],
    ) -> Result<u64, DomainError> {
        let count: i32 = sqlx::query_scalar(COUNT_MONITORS_FOR_GLOBAL_PROBE)
            .bind(required_id(probe)?)
            .bind(monitor_types)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn add_probe_to_monitors(
        &self,
        probe: &str,
        monitor_types: &[&str],
        limit: u32,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<Vec<String>, DomainError> {
        let probe = required_id(probe)?;
        let by_user = optional_id(by_user)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(GLOBAL_PROBE_MOVE_LOCK_STATEMENT)
            .bind(GLOBAL_PROBE_MOVE_LOCK_KEY)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let added: Vec<String> = sqlx::query_scalar(ADD_GLOBAL_PROBE_TO_MONITORS)
            .bind(probe)
            .bind(monitor_types)
            .bind(i64::from(limit))
            .bind(at(at_ms))
            .bind(by_user)
            .bind(MASTER_ADMIN_ACTOR)
            .fetch_all(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        Ok(added)
    }

    async fn request_packet_capture_stop(
        &self,
        project_id: &str,
        capture_id: &str,
        at_ms: i64,
    ) -> Result<Option<i64>, DomainError> {
        let asked: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(REQUEST_PACKET_CAPTURE_STOP)
            .bind(id_of(capture_id))
            .bind(id_of(project_id))
            .bind(at(at_ms))
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        Ok(asked.flatten().map(|asked| asked.timestamp_millis()))
    }
}
