//! SQL statements and row-mapping helpers for PostgreSQL `MonitorStore`.

use super::super::{
    at, failed, flag, id_of, ms_of, required_id, text, unsigned, uuid_text, PgCoreStore,
    SYSTEM_ACTOR,
};
use crate::monitors_parity::normalize_cloud_endpoint_host;
use crate::probe_valkey;
use crate::state::{
    MonitorRecord, MonitorStatusTimelineRow, MonitorTemplateChangeRecord,
    MonitorTemplateChangeSettings, PacketCaptureRecord, ProbeRecord, MANUAL_MONITOR_TYPE,
};
use crate::DomainError;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Who Node records as moving or adding a global probe's monitors
/// (`RecordActorType.MasterAdmin`).
pub(super) const MASTER_ADMIN_ACTOR: &str = "MasterAdmin";

/// The advisory lock a global probe's monitors are moved or added under, one
/// change at a time (`MOVE_GLOBAL_PROBE_MONITORS_LOCK_KEY`).
pub(super) const GLOBAL_PROBE_MOVE_LOCK_KEY: &str = "global-probe-monitor-move";

/// How Node takes that lock, in the change's own transaction.
pub(super) const GLOBAL_PROBE_MOVE_LOCK_STATEMENT: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

/// A monitor's own columns, of the monitors `$where` picks, oldest first or by `$order`.
macro_rules! monitors_where {
    ($where:literal) => {
        monitors_where!($where, r#""createdAt", "_id""#)
    };
    ($where:literal, $order:literal) => {
        concat!(
            r#"SELECT "_id", "projectId", "name", "monitorType", "currentMonitorStatusId",
               "disableActiveMonitoring", "isArchived",
               "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "monitorSteps",
               "monitoringInterval", "minimumProbeAgreement", "customFields",
               "monitorTemplateId", "networkDeviceId"
               FROM "Monitor" WHERE "deletedAt" IS NULL AND "#,
            $where,
            " ORDER BY ",
            $order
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
/// made, and nothing when nothing changed. Hands back the monitor it wrote.
pub(super) const UPSERT_MONITOR: &str = r#"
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
      EXCLUDED."customFields", EXCLUDED."monitorTemplateId", EXCLUDED."networkDeviceId")
    RETURNING to_jsonb(m)"#;

/// Probe `$2` added to monitor `$1` as Node adds one: in the monitor's
/// project, enabled, due now (`MonitorProbeService`); made after the one
/// added before it, so a monitor's probes read back in the order given.
pub(super) const ADD_MONITOR_PROBE: &str = r#"
    INSERT INTO "MonitorProbe" ("projectId", "probeId", "monitorId", "isEnabled", "lastPingAt",
      "nextPingAt", "createdByActorType", "version", "createdAt", "updatedAt")
    SELECT m."projectId", $2, m."_id", true, now(), now(), $3, 1, clock_timestamp(),
      clock_timestamp()
    FROM "Monitor" m
    WHERE m."_id" = $1 AND NOT EXISTS (SELECT 1 FROM "MonitorProbe" mp
      WHERE mp."monitorId" = m."_id" AND mp."probeId" = $2 AND mp."deletedAt" IS NULL)"#;

/// A status event written as given, and nothing when nothing changed.
pub(super) const UPSERT_TIMELINE_ROW: &str = r#"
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
pub(super) const SELECT_TEMPLATE_CHANGE_COLS: &str = r#"SELECT "_id", "projectId", "monitorTemplateId",
    "monitorTemplateName", "status", "settings", "monitorIds", "results", "progress",
    "error", "stopRequestedAt", "networkDeviceAutoImportRuleId",
    "networkDeviceAutoImportRuleName", "networkAlertPolicyId", "networkAlertPolicyName",
    "retryOfChangeId", "createdAt", "startedAt", "completedAt"
    FROM "MonitorTemplateChange""#;

pub(super) const UPSERT_TEMPLATE_CHANGE: &str = r#"
    INSERT INTO "MonitorTemplateChange" AS c ("_id", "projectId", "monitorTemplateId",
      "monitorTemplateName", "status", "settings", "monitorIds", "results", "progress",
      "error", "stopRequestedAt", "networkDeviceAutoImportRuleId",
      "networkDeviceAutoImportRuleName", "retryOfChangeId", "startedAt", "completedAt",
      "resumeCount", "version", "createdByActorType", "createdAt", "updatedAt",
      "networkAlertPolicyId", "networkAlertPolicyName")
    VALUES ($1, $2, $3,
      COALESCE($4, (SELECT "templateName" FROM "MonitorTemplate" WHERE "_id" = $3)),
      $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, 0, 1, $17, COALESCE($18, now()), now(),
      $19, $20)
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
pub(super) const REQUEST_PACKET_CAPTURE_STOP: &str = r#"
    UPDATE "PacketCapture" SET "stopRequestedAt" = COALESCE("stopRequestedAt", $3),
      "updatedAt" = now()
    WHERE "_id" = $1 AND "projectId" = $2 AND "status" = 'Running' AND "deletedAt" IS NULL
    RETURNING "stopRequestedAt""#;

/// Every monitor of global probe `$1` moved to global probe `$2`, the
/// oldest row of each, unless it is on `$2` already
/// (`MOVE_GLOBAL_PROBE_MONITORS_STATEMENT`): `$3` now, `$4` the master
/// administrator who asked, `$5` `MasterAdmin`.
pub(super) const MOVE_GLOBAL_PROBE_MONITORS: &str = r#"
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
pub(super) const COUNT_MONITORS_FOR_GLOBAL_PROBE: &str = concat!(
    r#"SELECT COUNT(*)::int AS "monitorCount""#,
    monitors_without_the_probe!()
);

/// A global probe added to at most `$3` of those monitors
/// (`ADD_GLOBAL_PROBE_TO_MONITORS_STATEMENT`): `$4` now, `$5` the master
/// administrator who asked, `$6` `MasterAdmin`.
pub(super) const ADD_GLOBAL_PROBE_TO_MONITORS: &str = concat!(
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
pub(super) fn monitor_from(row: &PgRow) -> Result<MonitorRecord, sqlx::Error> {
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

pub(super) fn timeline_row_from(row: &PgRow) -> Result<MonitorStatusTimelineRow, sqlx::Error> {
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

pub(super) fn change_from(row: &PgRow) -> Result<MonitorTemplateChangeRecord, sqlx::Error> {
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
    let results: Map<String, Value> = match row.try_get("results")? {
        Some(Value::Object(results)) => results,
        Some(lines @ Value::Array(_)) => Map::from_iter([("lines".to_string(), lines)]),
        _ => Map::new(),
    };
    let is_true = |key: &str| results.get(key) == Some(&Value::Bool(true));
    let count = |key: &str| {
        results
            .get(key)
            .and_then(Value::as_u64)
            .filter(|count| *count > 0)
    };
    let reason = |key: &str| {
        results
            .get(key)
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty())
            .map(str::to_string)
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
        results: results
            .get("lines")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        error: row.try_get("error")?,
        stop_requested_at_ms: ms_of(row, "stopRequestedAt")?,
        is_template_deleted: is_true("isTemplateDeleted"),
        template_still_linked_count: count("templateStillLinkedCount"),
        template_delete_error: reason("templateDeleteError"),
        auto_import_rule_id: uuid_text(row, "networkDeviceAutoImportRuleId")?,
        auto_import_rule_name: row.try_get("networkDeviceAutoImportRuleName")?,
        network_alert_policy_id: uuid_text(row, "networkAlertPolicyId")?,
        network_alert_policy_name: row.try_get("networkAlertPolicyName")?,
        is_auto_import_rule_pointed: is_true("isAutoImportRulePointed"),
        auto_import_rule_monitors_left_count: count("autoImportRuleMonitorsLeftCount"),
        auto_import_rule_error: reason("autoImportRuleError"),
        retry_of_change_id: uuid_text(row, "retryOfChangeId")?,
        created_at_ms: ms_of(row, "createdAt")?,
        started_at_ms: ms_of(row, "startedAt")?,
        completed_at_ms: ms_of(row, "completedAt")?,
        retry_count: 0,
    })
}

pub(super) const SELECT_PROBE_COLS: &str = r#"SELECT "_id", "projectId", "name", "description", "lastAlive",
    "iconFileId", "isGlobalProbe", "connectionStatus", "shouldAutoEnableProbeOnNewMonitors",
    "checksLateSince", "checksLastLateAt", "checksLastLateDueAt",
    "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt",
    "snmpTrapReceiver", "reportedVersion"
    FROM "Probe""#;

pub(super) fn probe_from(row: &PgRow) -> Result<ProbeRecord, sqlx::Error> {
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

pub(super) async fn enrich_probe_from_valkey(store: &PgCoreStore, probe: &mut ProbeRecord) {
    if store.cache.is_none() {
        return;
    }
    let now_ms = Utc::now().timestamp_millis();
    probe.key_refusal = probe_valkey::read_probe_key_refusal(store.cache.as_ref(), &probe.id).await;
    probe.recent_problems =
        probe_valkey::read_probe_recent_problems(store.cache.as_ref(), &probe.id, now_ms).await;
    let sc = probe_valkey::read_probe_self_checks(store.cache.as_ref(), &probe.id, now_ms).await;
    if let Some(arr) = sc.get("replicas").and_then(Value::as_array) {
        probe.self_checks = arr.clone();
    }
}

pub(super) fn capture_from(row: &PgRow) -> Result<PacketCaptureRecord, sqlx::Error> {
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
pub(super) fn extract_latest_response_time_ms(last_log: Option<&Value>) -> Option<f64> {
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
pub(super) fn match_cloud_endpoints(
    endpoints: Option<&Value>,
    targets: &HashSet<String>,
) -> Option<String> {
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
pub(super) async fn write_timeline_row(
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
    pub(super) async fn monitors_from(
        &self,
        rows: Vec<PgRow>,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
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
    pub(super) async fn ids_for(
        &self,
        statement: &str,
        id: Uuid,
    ) -> Result<Vec<String>, DomainError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(statement))
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        Ok(ids.into_iter().map(|id| id.to_string()).collect())
    }
}
