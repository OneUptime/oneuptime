//! Lifecycle helpers for `MonitorHooks` matching Node's `MonitorService`,
//! `IncomingEmailMonitorAddress`, `MonitorTemplateChangeProvenance`, and
//! `MonitorProbeService`.

use super::{
    extract_str, root_props, ChronoDuration, DbError, HookCache, HookContext, InteractionProps,
    Map, PgPool, PgRow, UpdateBy, Utc, Uuid, Value,
};
use crate::monitoring_interval::{next_check_after, telemetry_next_run_at};
use crate::probe_pending_work;
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::relation_id;
use ou_db_pg::writes_with_record::WritesWithRecord;
use serde_json::json;
use sqlx::PgConnection;
use std::collections::{BTreeSet, HashSet};

const MONITORS_CLEANED_UP_PER_DELETE: usize = 500;
const STATUS_PAGE_RESOURCE_DELETE_LIMIT: u32 = 1000;
const MONITOR_PROBE_LIMIT_PER_PROJECT: u32 = 1000;

fn root_no_hooks() -> InteractionProps {
    InteractionProps::root_no_hooks()
}

const GENERATED_LOCAL_PART_PREFIX: &str = "monitor-";
const WORKFLOW_LOCAL_PART_PREFIX: &str = "workflow-";
const CUSTOM_LOCAL_PART_MIN_LENGTH: usize = 3;
const CUSTOM_LOCAL_PART_MAX_LENGTH: usize = 64;

const RESERVED_CUSTOM_LOCAL_PARTS: &[&str] = &[
    "abuse",
    "admin",
    "administrator",
    "hostmaster",
    "mailer-daemon",
    "noc",
    "postmaster",
    "root",
    "security",
    "webmaster",
];

pub(super) const MONITOR_TEMPLATE_RELATION_KEYS: &[&str] =
    &["monitorTemplateId", "monitorTemplate"];
const NETWORK_DEVICE_KEYS: &[&str] = &["networkDeviceId", "networkDevice"];

const PAUSE_FLAG_COLUMNS: &[&str] = &[
    "isArchived",
    "disableActiveMonitoring",
    "disableActiveMonitoringBecauseOfManualIncident",
    "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
];

const TELEMETRY_MONITOR_TYPES: &[&str] = &[
    "Logs",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Metrics",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
];

/// Returns `true` when `monitor_type` is evaluated by the telemetry worker
/// (`MonitorTypeHelper.isTelemetryMonitor`).
fn is_telemetry_monitor(monitor_type: &str) -> bool {
    TELEMETRY_MONITOR_TYPES.contains(&monitor_type)
}

// ============================================================================
// IncomingEmailMonitorAddress validation
// ============================================================================

fn is_valid_custom_local_part_chars(local_part: &str) -> bool {
    let bytes = local_part.as_bytes();
    let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(first) || !is_alnum(last) {
        return false;
    }
    bytes
        .iter()
        .all(|&b| is_alnum(b) || b == b'.' || b == b'_' || b == b'-')
}

fn is_prefixed_uuid(local_part: &str, prefix: &str) -> bool {
    local_part
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.len() == 36 && Uuid::try_parse(rest).is_ok())
}

fn get_custom_local_part_error(local_part: &str) -> Option<String> {
    if local_part.is_empty() {
        return Some("Please enter a name for the email address.".to_string());
    }
    if local_part.len() < CUSTOM_LOCAL_PART_MIN_LENGTH {
        return Some(format!(
            "The email address name must be at least {CUSTOM_LOCAL_PART_MIN_LENGTH} characters long."
        ));
    }
    if local_part.len() > CUSTOM_LOCAL_PART_MAX_LENGTH {
        return Some(format!(
            "The email address name cannot be longer than {CUSTOM_LOCAL_PART_MAX_LENGTH} characters."
        ));
    }
    if !is_valid_custom_local_part_chars(local_part) {
        return Some(
            "The email address name can only contain lowercase letters, numbers, dots (.), hyphens (-) and underscores (_), and must start and end with a letter or number."
                .to_string(),
        );
    }
    if local_part.contains("..") {
        return Some("The email address name cannot contain two dots in a row.".to_string());
    }
    if is_prefixed_uuid(local_part, GENERATED_LOCAL_PART_PREFIX) {
        return Some(format!(
            "Names in the form \"{GENERATED_LOCAL_PART_PREFIX}<id>\" are reserved for generated addresses. Please choose a different name."
        ));
    }
    if is_prefixed_uuid(local_part, WORKFLOW_LOCAL_PART_PREFIX) {
        return Some(format!(
            "Names in the form \"{WORKFLOW_LOCAL_PART_PREFIX}<id>\" are reserved for workflow email addresses. Please choose a different name."
        ));
    }
    if RESERVED_CUSTOM_LOCAL_PARTS.contains(&local_part) {
        return Some(format!(
            "\"{local_part}\" is reserved and cannot be used as a monitor email address. Please choose a different name."
        ));
    }
    None
}

fn normalize_custom_local_part(raw: &str, inbound_domain: Option<&str>) -> Result<String, DbError> {
    let mut local_part = raw.trim().to_ascii_lowercase();
    if let Some(at_idx) = local_part.rfind('@') {
        let domain = &local_part[at_idx + 1..];
        let configured = inbound_domain
            .map(|d| d.trim().to_ascii_lowercase())
            .filter(|d| !d.is_empty());
        let Some(expected_domain) = configured else {
            return Err(DbError::BadData(
                "Please enter only the part of the email address before the @.".to_string(),
            ));
        };
        if domain != expected_domain {
            return Err(DbError::BadData(format!(
                "Monitor email addresses must use the inbound email domain @{expected_domain}. Please enter only the part before the @."
            )));
        }
        local_part.truncate(at_idx);
    }
    if let Some(err) = get_custom_local_part_error(&local_part) {
        return Err(DbError::BadData(err));
    }
    Ok(local_part)
}

fn inbound_email_domain_from_env() -> Option<String> {
    EnvSource::from_process_env()
        .ok()
        .and_then(|env| env.get_non_empty("INBOUND_EMAIL_DOMAIN"))
}

/// Validates and normalizes `incomingEmailCustomLocalPart` on create (when present in payload).
pub(super) async fn validate_incoming_email_custom_local_part_create(
    ctx: HookContext<'_>,
    data: &mut PgRow,
    monitor_type: &str,
) -> Result<(), DbError> {
    let Some(raw_val) = data.get("incomingEmailCustomLocalPart") else {
        return Ok(());
    };
    if raw_val.is_null() || raw_val.as_str() == Some("") {
        data.insert("incomingEmailCustomLocalPart".to_string(), Value::Null);
        return Ok(());
    }
    let Some(raw) = raw_val.as_str() else {
        return Err(DbError::BadData(
            "Incoming email custom address must be a string.".to_string(),
        ));
    };
    let inbound_domain = inbound_email_domain_from_env();
    let local_part = normalize_custom_local_part(raw, inbound_domain.as_deref())?;
    if monitor_type != "Incoming Email" {
        return Err(DbError::BadData(
            "Custom email addresses can only be set on Incoming Email monitors.".to_string(),
        ));
    }
    data.insert(
        "incomingEmailCustomLocalPart".to_string(),
        Value::String(local_part.clone()),
    );

    let mut query = Map::new();
    query.insert(
        "incomingEmailCustomLocalPart".to_string(),
        Value::String(local_part.clone()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let holders = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?
        .rows;
    if !holders.is_empty() {
        let address = match inbound_domain.as_deref() {
            Some(domain) => format!("{local_part}@{domain}"),
            None => local_part,
        };
        return Err(DbError::BadData(format!(
            "The email address {address} is already used by another monitor. Please choose a different name."
        )));
    }
    Ok(())
}

/// Validates and normalizes `incomingEmailCustomLocalPart` on update
/// (`MonitorService.validateIncomingEmailCustomLocalPartUpdate`).
pub(super) async fn validate_incoming_email_custom_local_part_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(raw_val) = update_by.data.get("incomingEmailCustomLocalPart") else {
        return Ok(());
    };
    if raw_val.is_null() || raw_val.as_str() == Some("") {
        update_by
            .data
            .insert("incomingEmailCustomLocalPart".to_string(), Value::Null);
        return Ok(());
    }
    let Some(raw) = raw_val.as_str() else {
        return Err(DbError::BadData(
            "Incoming email custom address must be a string.".to_string(),
        ));
    };
    let inbound_domain = inbound_email_domain_from_env();
    let local_part = normalize_custom_local_part(raw, inbound_domain.as_deref())?;
    update_by.data.insert(
        "incomingEmailCustomLocalPart".to_string(),
        Value::String(local_part.clone()),
    );

    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("monitorType".to_string(), Value::Bool(true));
    let matched = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    if matched.len() > 1 {
        return Err(DbError::BadData(
            "A custom email address can only be set on one monitor at a time.".to_string(),
        ));
    }
    let Some(target) = matched.first() else {
        return Ok(());
    };
    let target_type = extract_str(target.get("monitorType")).unwrap_or_default();
    if target_type != "Incoming Email" {
        return Err(DbError::BadData(
            "Custom email addresses can only be set on Incoming Email monitors.".to_string(),
        ));
    }
    let target_id = target
        .get("_id")
        .and_then(relation_id::read)
        .unwrap_or_default();

    let mut query = Map::new();
    query.insert(
        "incomingEmailCustomLocalPart".to_string(),
        Value::String(local_part.clone()),
    );
    let mut holder_select = Map::new();
    holder_select.insert("_id".to_string(), Value::Bool(true));
    let holders = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&holder_select),
            None,
            0,
            2,
            &root_no_hooks(),
            false,
        )
        .await?
        .rows;
    let taken_by_other = holders.iter().any(|h| {
        h.get("_id")
            .and_then(relation_id::read)
            .is_some_and(|hid| !hid.eq_ignore_ascii_case(&target_id))
    });
    if taken_by_other {
        let address = match inbound_domain.as_deref() {
            Some(domain) => format!("{local_part}@{domain}"),
            None => local_part,
        };
        return Err(DbError::BadData(format!(
            "The email address {address} is already used by another monitor. Please choose a different name."
        )));
    }
    Ok(())
}

// ============================================================================
// Template provenance & networkDeviceTieSource
// ============================================================================

fn read_network_device_tie_source(val: Option<&Value>) -> Option<&'static str> {
    match val.and_then(Value::as_str).map(str::trim) {
        Some("Automatic") => Some("Automatic"),
        Some("Person") => Some("Person"),
        _ => None,
    }
}

fn network_device_tie_source_of_write(data: &PgRow, is_root: bool) -> &'static str {
    if is_root {
        if let Some(named) = read_network_device_tie_source(data.get("networkDeviceTieSource")) {
            return named;
        }
    }
    "Person"
}

pub(super) fn is_written(data: &PgRow, keys: &[&str]) -> bool {
    keys.iter().any(|key| data.contains_key(*key))
}

/// Stamps `createdFromMonitorTemplateId` and `networkDeviceTieSource` in `on_create_permitted`.
pub(super) fn stamp_create_provenance_and_tie_source(
    data: &mut PgRow,
    is_root: bool,
) -> Result<(), DbError> {
    let template_id =
        relation_id::read_consistent(data, MONITOR_TEMPLATE_RELATION_KEYS, "Monitor Template")?;
    let has_created_from = data
        .get("createdFromMonitorTemplateId")
        .and_then(relation_id::read)
        .is_some();
    if let Some(tid) = template_id {
        if !has_created_from {
            data.insert(
                "createdFromMonitorTemplateId".to_string(),
                Value::String(tid),
            );
        }
    }

    let device_id = relation_id::read_consistent(data, NETWORK_DEVICE_KEYS, "Network Device")?;
    if device_id.is_some() {
        let source = network_device_tie_source_of_write(data, is_root);
        data.insert(
            "networkDeviceTieSource".to_string(),
            Value::String(source.to_string()),
        );
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct TemplateProvenancePatch {
    created_from_monitor_template_id: Option<String>,
    clear_network_alert_policy_id: bool,
    released_from_network_alert_policy_id: Option<String>,
}

impl TemplateProvenancePatch {
    fn is_empty(&self) -> bool {
        self.created_from_monitor_template_id.is_none()
            && !self.clear_network_alert_policy_id
            && self.released_from_network_alert_policy_id.is_none()
    }

    fn apply_to_map(&self, target: &mut PgRow) {
        if let Some(ref tid) = self.created_from_monitor_template_id {
            target.insert(
                "createdFromMonitorTemplateId".to_string(),
                Value::String(tid.clone()),
            );
        }
        if self.clear_network_alert_policy_id {
            target.insert("networkAlertPolicyId".to_string(), Value::Null);
        }
        if let Some(ref policy_id) = self.released_from_network_alert_policy_id {
            target.insert(
                "releasedFromNetworkAlertPolicyId".to_string(),
                Value::String(policy_id.clone()),
            );
        }
    }
}

fn same_opt_id(a: Option<&str>, b: Option<&str>) -> bool {
    let norm = |s: Option<&str>| s.map(|v| v.trim().to_ascii_lowercase()).unwrap_or_default();
    norm(a) == norm(b)
}

fn compute_template_provenance_patch(
    stored: &PgRow,
    written_template_id: Option<&str>,
    is_root: bool,
) -> TemplateProvenancePatch {
    let stored_template_id = stored.get("monitorTemplateId").and_then(relation_id::read);
    let stored_created_from = stored
        .get("createdFromMonitorTemplateId")
        .and_then(relation_id::read);
    let stored_policy_id = stored
        .get("networkAlertPolicyId")
        .and_then(relation_id::read);

    if same_opt_id(stored_template_id.as_deref(), written_template_id) {
        return TemplateProvenancePatch::default();
    }

    let mut patch = TemplateProvenancePatch::default();

    if is_root && stored_policy_id.is_some() {
        if let Some(written) = written_template_id {
            if !same_opt_id(stored_created_from.as_deref(), Some(written)) {
                patch.created_from_monitor_template_id = Some(written.to_string());
            }
            return patch;
        }
    }

    if stored_created_from.is_none() {
        if let Some(stored_tid) = stored_template_id {
            patch.created_from_monitor_template_id = Some(stored_tid);
        }
    }

    if let Some(policy_id) = stored_policy_id {
        if !is_root {
            patch.clear_network_alert_policy_id = true;
            patch.released_from_network_alert_policy_id = Some(policy_id);
        }
    }

    patch
}

/// Applies template provenance & `networkDeviceTieSource` in `on_update_permitted`.
pub(super) async fn apply_update_provenance_and_tie_source(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if is_written(&update_by.data, MONITOR_TEMPLATE_RELATION_KEYS) {
        let written_template_id = relation_id::read_consistent(
            &update_by.data,
            MONITOR_TEMPLATE_RELATION_KEYS,
            "Monitor Template",
        )?;
        let mut select = Map::new();
        for col in [
            "_id",
            "monitorTemplateId",
            "createdFromMonitorTemplateId",
            "networkAlertPolicyId",
        ] {
            select.insert(col.to_string(), Value::Bool(true));
        }
        let monitors = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;

        let is_root = update_by.props.is_root;
        let patches: Vec<(String, TemplateProvenancePatch)> = monitors
            .iter()
            .filter_map(|m| {
                let id = m.get("_id").and_then(relation_id::read)?;
                let patch =
                    compute_template_provenance_patch(m, written_template_id.as_deref(), is_root);
                Some((id, patch))
            })
            .collect();

        if let Some((_, first)) = patches.first() {
            if !patches.iter().all(|(_, p)| p.is_empty()) {
                if patches.iter().all(|(_, p)| p == first) {
                    first.apply_to_map(&mut update_by.server_set_columns);
                } else {
                    for (monitor_id, patch) in &patches {
                        if patch.is_empty() {
                            continue;
                        }
                        let mut row_query = Map::new();
                        row_query.insert("_id".to_string(), Value::String(monitor_id.clone()));
                        let mut row_data = PgRow::new();
                        patch.apply_to_map(&mut row_data);
                        ctx.service
                            .update_by(
                                ctx.table,
                                UpdateBy::new(row_query, row_data, root_no_hooks()),
                            )
                            .await?;
                    }
                }
            }
        }
    }

    if is_written(&update_by.data, NETWORK_DEVICE_KEYS) {
        let source = network_device_tie_source_of_write(&update_by.data, update_by.props.is_root);
        update_by.server_set_columns.insert(
            "networkDeviceTieSource".to_string(),
            Value::String(source.to_string()),
        );
    }

    Ok(())
}

// ============================================================================
// Delete side effects: StatusPageResource cleanup & bound NetworkDevice refresh
// ============================================================================

/// Deletes every `StatusPageResource` referencing `monitor_ids` in chunks of 500
/// (`MonitorService.deleteStatusPageResourcesOfMonitors`).
pub(super) async fn delete_status_page_resources_of_monitors(
    ctx: HookContext<'_>,
    monitor_ids: &[String],
) -> Result<(), DbError> {
    if monitor_ids.is_empty() {
        return Ok(());
    }
    let Some(spr_table) = find_table("StatusPageResource") else {
        return Ok(());
    };
    for chunk in monitor_ids.chunks(MONITORS_CLEANED_UP_PER_DELETE) {
        loop {
            let mut query = Map::new();
            query.insert(
                "monitorId".to_string(),
                json!({ "_type": "Includes", "value": chunk }),
            );
            let mut delete_by = ou_db_pg::DeleteBy::new(query, root_props());
            delete_by.limit = STATUS_PAGE_RESOURCE_DELETE_LIMIT;
            delete_by.skip = 0;
            let deleted = ctx.service.delete_by(spr_table, delete_by).await?;
            if deleted < u64::from(STATUS_PAGE_RESOURCE_DELETE_LIMIT) {
                break;
            }
        }
    }
    Ok(())
}

/// Finds `NetworkDevice` IDs currently bound via `NetworkDevice.monitorId` before monitor delete.
pub(super) async fn find_bound_network_device_ids(
    ctx: HookContext<'_>,
    monitor_ids: &[String],
) -> Vec<Uuid> {
    if monitor_ids.is_empty() {
        return Vec::new();
    }
    let Some(device_table) = find_table("NetworkDevice") else {
        return Vec::new();
    };
    let mut query = Map::new();
    query.insert(
        "monitorId".to_string(),
        json!({ "_type": "Includes", "value": monitor_ids }),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    match ctx
        .service
        .find_by(
            device_table,
            query,
            Some(&select),
            None,
            0,
            STATUS_PAGE_RESOURCE_DELETE_LIMIT,
            &root_props(),
            false,
        )
        .await
    {
        Ok(found) => found
            .rows
            .into_iter()
            .filter_map(|row| row.get("_id").and_then(relation_id::read))
            .filter_map(|id| Uuid::try_parse(&id).ok())
            .collect(),
        Err(err) => {
            tracing::error!(
                error = %err,
                "Error looking up network devices bound to monitors pending deletion"
            );
            Vec::new()
        }
    }
}

// ============================================================================
// Update success side effects: pause lifted, interval reschedule, log pruning
// ============================================================================

/// Returns `true` when `data` sets any of the four monitor pause flags to `false`
/// (`MonitorService.liftsAPause`).
pub(super) fn lifts_a_pause(data: &PgRow) -> bool {
    PAUSE_FLAG_COLUMNS
        .iter()
        .any(|flag| data.get(*flag) == Some(&Value::Bool(false)))
}

async fn mark_probes_pending(
    cache: Option<&dyn HookCache>,
    probe_ids: impl IntoIterator<Item = String>,
) {
    let Some(cache) = cache else {
        return;
    };
    let unique: BTreeSet<String> = probe_ids
        .into_iter()
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    for probe_id in unique {
        probe_pending_work::mark_pending(cache, &probe_id, probe_pending_work::feature::MONITORS)
            .await;
    }
}

/// Moves every `MonitorProbe` for `monitor_ids` to be due now (`LEAST(COALESCE(nextPingAt, now), now)`)
/// and marks enabled probes pending in Valkey (`MonitorProbeService.makeDueNowForMonitors`).
pub(super) async fn make_due_now_for_monitors(
    pool: Option<&PgPool>,
    cache: Option<&dyn HookCache>,
    monitor_ids: &[Uuid],
) {
    if monitor_ids.is_empty() {
        return;
    }
    let Some(pool) = pool else {
        return;
    };
    let now = Utc::now();
    let rows: Result<Vec<(String,)>, sqlx::Error> = sqlx::query_as(
        r#"WITH "madeDue" AS (
               UPDATE "MonitorProbe"
               SET "nextPingAt" = LEAST(COALESCE("nextPingAt", $2::timestamptz), $2::timestamptz)
               WHERE "monitorId" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
               RETURNING "probeId", "isEnabled"
           )
           SELECT DISTINCT "probeId"::text AS "probeId"
           FROM "madeDue"
           WHERE "probeId" IS NOT NULL
             AND "isEnabled" = true"#,
    )
    .bind(monitor_ids)
    .bind(now)
    .fetch_all(pool)
    .await;

    match rows {
        Ok(probe_rows) => {
            mark_probes_pending(cache, probe_rows.into_iter().map(|(pid,)| pid)).await;
        }
        Err(err) => {
            tracing::error!(
                error = %err,
                "MonitorHooks: make_due_now_for_monitors failed"
            );
        }
    }
}

/// Why a monitor keeps its interval when its next check cannot be written with a new one.
const NEXT_CHECK_NOT_WRITTEN: &str = "The monitor still has its old interval: the time of its next check could not be saved with the new one. Nothing was changed. Please try again.";

/// When a monitor is checked next, written with its interval: a new one counts from the change
/// (`MonitorProbeService.updateNextPingAtForMonitor`, `MonitorService.rescheduleTelemetryMonitor`).
#[derive(Debug)]
pub(super) struct NextCheck;

#[async_trait]
impl WritesWithRecord for NextCheck {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "monitorType", "monitoringInterval"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let text = |column: &str| after.get(column).and_then(Value::as_str);
        let Some(monitor_id) = text("_id").and_then(|id| Uuid::parse_str(id).ok()) else {
            return Ok(());
        };
        let (monitor_type, interval) = (text("monitorType"), text("monitoringInterval"));
        write_next_check(connection, monitor_id, monitor_type, interval)
            .await
            .map_err(|error| {
                tracing::error!(%error, %monitor_id, "a monitor's next check was not written with its new interval");
                DbError::ServiceUnavailable(NEXT_CHECK_NOT_WRITTEN.to_string())
            })
    }
}

/// Moves the next check of a monitor, by its probes and, where it reads telemetry, by the server,
/// to the first run of `interval` from now on. A telemetry monitor that is due (`NULL`) stays due.
async fn write_next_check(
    connection: &mut PgConnection,
    monitor_id: Uuid,
    monitor_type: Option<&str>,
    interval: Option<&str>,
) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    if interval.is_some_and(|interval| !interval.trim().is_empty()) {
        let next = interval
            .and_then(|interval| next_check_after(interval, now))
            .unwrap_or(now + ChronoDuration::minutes(1));
        sqlx::query(
            r#"UPDATE "MonitorProbe" SET "nextPingAt" = $2
               WHERE "monitorId" = $1 AND "probeId" IS NOT NULL AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .bind(next)
        .execute(&mut *connection)
        .await?;
    }
    if monitor_type.is_some_and(is_telemetry_monitor) {
        let next = telemetry_next_run_at(&monitor_id.to_string(), interval, now);
        sqlx::query(
            r#"UPDATE "Monitor" SET "telemetryMonitorNextMonitorAt" = $2
               WHERE "_id" = $1 AND "telemetryMonitorNextMonitorAt" IS NOT NULL"#,
        )
        .bind(monitor_id)
        .bind(next)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// Tells the probes of `monitor_ids` that a check of theirs may be due sooner than they were told
/// (#12311). One that is not told asks again by itself within five minutes.
pub(super) async fn tell_probes_of_next_checks(
    pool: Option<&PgPool>,
    cache: Option<&dyn HookCache>,
    monitor_ids: &[Uuid],
) {
    let (Some(pool), Some(_)) = (pool, cache) else {
        return;
    };
    let probes: Result<Vec<String>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT DISTINCT "probeId"::text FROM "MonitorProbe"
           WHERE "monitorId" = ANY($1) AND "probeId" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_ids)
    .fetch_all(pool)
    .await;
    match probes {
        Ok(probes) => mark_probes_pending(cache, probes).await,
        Err(error) => {
            tracing::warn!(%error, "the probes of monitors with a new interval could not be told");
        }
    }
}

/// Extracts every step ID from a `monitorSteps` JSON payload (`MonitorService.extractMonitorStepIds`).
pub(super) fn extract_monitor_step_ids(monitor_steps: &Value) -> Vec<String> {
    let Some(obj) = monitor_steps.as_object() else {
        return Vec::new();
    };
    let raw_steps = obj
        .get("value")
        .and_then(Value::as_object)
        .and_then(|v| v.get("monitorStepsInstanceArray"))
        .or_else(|| obj.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array);
    let Some(steps) = raw_steps else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for step in steps {
        let Some(step_obj) = step.as_object() else {
            continue;
        };
        let id = step_obj
            .get("value")
            .and_then(Value::as_object)
            .and_then(|v| v.get("id"))
            .or_else(|| step_obj.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(id) = id {
            ids.push(id.to_string());
        }
    }
    ids
}

/// Prunes keys from `MonitorProbe.lastMonitoringLog` that no longer correspond to any step in
/// `valid_step_ids` and clears `lastCheckTimes` (`MonitorProbeService.pruneStaleLastMonitoringLogEntries`).
pub(super) async fn prune_stale_last_monitoring_log_entries(
    ctx: HookContext<'_>,
    monitor_id: &str,
    valid_step_ids: &[String],
) {
    let Some(mp_table) = find_table("MonitorProbe") else {
        return;
    };
    let valid_set: HashSet<&str> = valid_step_ids.iter().map(String::as_str).collect();
    let mut query = Map::new();
    query.insert(
        "monitorId".to_string(),
        Value::String(monitor_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("lastMonitoringLog".to_string(), Value::Bool(true));

    let Ok(found) = ctx
        .service
        .find_by(
            mp_table,
            query,
            Some(&select),
            None,
            0,
            MONITOR_PROBE_LIMIT_PER_PROJECT,
            &root_no_hooks(),
            false,
        )
        .await
    else {
        return;
    };

    for row in found.rows {
        let Some(row_id) = row.get("_id").and_then(relation_id::read) else {
            continue;
        };
        let Some(existing_log) = row.get("lastMonitoringLog").and_then(Value::as_object) else {
            continue;
        };
        let mut pruned = Map::new();
        let mut removed_any = false;
        for (k, v) in existing_log {
            if valid_set.contains(k.as_str()) {
                pruned.insert(k.clone(), v.clone());
            } else {
                removed_any = true;
            }
        }
        if !removed_any {
            continue;
        }
        let mut upd_q = Map::new();
        upd_q.insert("_id".to_string(), Value::String(row_id));
        let mut upd_d = PgRow::new();
        upd_d.insert("lastMonitoringLog".to_string(), Value::Object(pruned));
        upd_d.insert("lastCheckTimes".to_string(), Value::Null);
        let _ = ctx
            .service
            .update_by(mp_table, UpdateBy::new(upd_q, upd_d, root_no_hooks()))
            .await;
    }
}
