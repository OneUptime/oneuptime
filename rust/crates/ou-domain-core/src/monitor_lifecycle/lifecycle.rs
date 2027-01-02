use super::left_open::{LeftOpen, LeftRecords};
use super::*;
use crate::pg_store::failed;
use ou_db_pg::{relation_id, StepsLeft};
use ou_model_hooks::monitor_of_template::{
    intervals_differ, keep_targets, steps_differ, StepsDoNotMatch, Targets,
};
use ou_model_hooks::monitor_template_change::running_criteria_change;
use ou_model_hooks::network_device_status::follow_monitor_status;
use ou_workers::after_a_change::settle;
use serde::Serialize;
use std::collections::hash_map::Entry;

/// Builds synced `monitorSteps` for a linked monitor matching `MonitorTemplateService.buildMonitorStepsUpdate`:
/// 1. Preserves `doNotSyncFields` declared on template steps (or strips the policy key).
/// 2. For `Network Device` templates, rebinds every step to the monitor's own device ID.
/// 3. For device-provisioned target monitors (`Ping`, `IP`, `Port`, `NTP`, `Website`, `API`,
///    `SSL Certificate` with `auto_provisioned_network_device_id`), preserves each monitor's own
///    target address or URL host.
/// 4. For any other monitor, leaves it what it watches when `targets` says so.
pub fn build_monitor_steps_for_template_sync(
    template_monitor_type: &str,
    template_monitor_steps: Option<&Value>,
    current_monitor_steps: Option<&Value>,
    auto_provisioned_network_device_id: Option<&str>,
    targets: Targets,
) -> Result<Value, DomainError> {
    let Some(steps) = template_monitor_steps else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };

    let has_steps_array = unwrap_step_container(steps)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .is_some_and(Value::is_array);
    if !has_steps_array {
        return Ok(steps.clone());
    }

    let mut merged = if has_excluded_sync_fields(Some(steps))? {
        if template_monitor_type.trim().is_empty() {
            return Err(DomainError::BadData(
                TEMPLATE_WITHOUT_TYPE_REFUSAL.to_string(),
            ));
        }
        build_synced_monitor_steps(Some(steps), current_monitor_steps, template_monitor_type)?
    } else {
        strip_do_not_sync_fields_from_steps(steps)
    };

    let provenance_device_id = auto_provisioned_network_device_id
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if template_monitor_type.trim() == "Network Device" {
        merged = if let Some(dev_id) = provenance_device_id {
            rebind_network_device_monitor_steps(Some(&merged), dev_id)?
        } else {
            build_synced_network_device_monitor_steps(Some(&merged), current_monitor_steps, None)?
        };
    } else if is_device_target_monitor_type(template_monitor_type) && provenance_device_id.is_some()
    {
        merged = keep_device_target_address(
            Some(&merged),
            current_monitor_steps,
            Some(template_monitor_type),
        )?;
    } else if targets == Targets::OfTheMonitor {
        keep_targets(&mut merged, current_monitor_steps).map_err(|StepsDoNotMatch| {
            DomainError::BadData(STEP_MATCH_FAILED_REFUSAL.to_string())
        })?;
    }

    Ok(merged)
}

/// What `fields` of `template` write to `monitor`: only what the template says. An empty probe
/// agreement says that all probes must agree, and no labels say that it has none, so both are
/// written; without steps or an interval the monitor keeps its own. The step fields that the template
/// keeps out of a sync stay the monitor's, as do its own device or address, what it watches when
/// `targets` says so, and what somebody typed into a custom field that the template gives no
/// default (`MonitorTemplateService`'s `buildUpdateData`, `buildMonitorStepsUpdate` and
/// `buildCustomFieldsUpdate`).
pub fn template_fields_patch(
    template: &MonitorTemplateRecord,
    monitor: &MonitorRecord,
    fields: &[impl AsRef<str>],
    auto_provisioned_network_device_id: Option<&str>,
    targets: Targets,
) -> Result<Map<String, Value>, DomainError> {
    let mut patch = Map::new();
    for field in fields {
        let field = field.as_ref();
        let value = match field {
            "monitorSteps" => match &template.monitor_steps {
                Some(steps) => {
                    let effective_type = if !template.monitor_type.trim().is_empty() {
                        template.monitor_type.as_str()
                    } else {
                        monitor.monitor_type.as_str()
                    };
                    Some(build_monitor_steps_for_template_sync(
                        effective_type,
                        Some(steps),
                        monitor.monitor_steps.as_ref(),
                        auto_provisioned_network_device_id,
                        targets,
                    )?)
                }
                None => None,
            },
            "monitoringInterval" => template.monitoring_interval.clone().map(Value::from),
            "minimumProbeAgreement" => Some(json!(template.minimum_probe_agreement)),
            "labels" => Some(json!(template.label_ids)),
            "customFields" => {
                if has_template_custom_field_defaults(template.custom_fields.as_ref()) {
                    overlay_template_custom_fields(
                        monitor.custom_fields.as_ref(),
                        template.custom_fields.as_ref(),
                    )
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(value) = value {
            patch.insert(field.to_string(), value);
        }
    }
    Ok(patch)
}

/// What a monitor linked to a template does otherwise than its template says now, by the card of
/// the template's page that says it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct TemplateDifferences {
    /// Its criteria, or how its steps check. What it watches is its own, and no difference.
    pub criteria: bool,
    /// How often it is checked, or how many probes must agree.
    pub interval: bool,
}

/// Compares a monitor with its template as a sync that leaves it what it watches would change it.
/// Steps that such a sync refuses to match differ: the sync says why when it is asked for.
pub fn template_differences(
    template: &MonitorTemplateRecord,
    monitor: &MonitorRecord,
    auto_provisioned_network_device_id: Option<&str>,
) -> TemplateDifferences {
    if monitor.monitor_type.trim() == "Manual" {
        return TemplateDifferences::default();
    }
    let given = template_fields_patch(
        template,
        monitor,
        &["monitorSteps"],
        auto_provisioned_network_device_id,
        Targets::OfTheMonitor,
    )
    .map(|mut patch| patch.remove("monitorSteps"));
    let criteria = match given {
        Ok(Some(given)) => steps_differ(given, monitor.monitor_steps.as_ref()),
        Ok(None) => false,
        Err(_) => true,
    };
    let interval = intervals_differ(
        template.monitoring_interval.as_deref(),
        monitor.monitoring_interval.as_deref(),
    ) || template.minimum_probe_agreement != monitor.minimum_probe_agreement;
    TemplateDifferences { criteria, interval }
}

/// Lays a patch of [`template_fields_patch`], and the template it links, over a record.
pub fn lay_template_patch_over_monitor(monitor: &mut MonitorRecord, patch: &Map<String, Value>) {
    for (field, value) in patch {
        let text = || value.as_str().map(str::to_string);
        match field.as_str() {
            "monitorTemplateId" => monitor.monitor_template_id = text(),
            "monitorSteps" => monitor.monitor_steps = Some(value.clone()),
            "monitoringInterval" => monitor.monitoring_interval = text(),
            "minimumProbeAgreement" => {
                monitor.minimum_probe_agreement = value.as_i64().and_then(|n| n.try_into().ok());
            }
            "labels" => {
                let ids = value.as_array().into_iter().flatten();
                monitor.label_ids = ids.filter_map(Value::as_str).map(str::to_string).collect();
            }
            "customFields" => monitor.custom_fields = Some(value.clone()),
            _ => {}
        }
    }
}

/// Applies the requested `fields` from `template` onto `monitor` (see [`template_fields_patch`]).
#[cfg(any(test, feature = "testkit"))]
pub fn apply_template_fields_to_monitor_with_provenance(
    template: &MonitorTemplateRecord,
    monitor: &mut MonitorRecord,
    fields: &[String],
    auto_provisioned_network_device_id: Option<&str>,
) -> Result<(), DomainError> {
    let patch = template_fields_patch(
        template,
        monitor,
        fields,
        auto_provisioned_network_device_id,
        Targets::OfTheTemplate,
    )?;
    lay_template_patch_over_monitor(monitor, &patch);
    Ok(())
}

/// Applies the requested `fields` from `template` onto `monitor`, using `monitor.network_device_id`
/// as fallback device provenance when called without an explicit PostgreSQL provenance lookup.
#[cfg(test)]
pub fn apply_template_fields_to_monitor(
    template: &MonitorTemplateRecord,
    monitor: &mut MonitorRecord,
    fields: &[String],
) -> Result<(), DomainError> {
    let provenance = monitor.network_device_id.clone();
    apply_template_fields_to_monitor_with_provenance(
        template,
        monitor,
        fields,
        provenance.as_deref(),
    )
}

/// Parses & validates `MonitorTemplateChangeSettings` matching Node's `assertMonitorTemplateChangeSettings`.
pub fn parse_template_change_settings(
    payload: &Map<String, Value>,
    has_template: bool,
) -> Result<MonitorTemplateChangeSettings, DomainError> {
    let settings_obj = payload.get("settings").and_then(Value::as_object);
    let kind_raw = settings_obj
        .and_then(|s| s.get("kind"))
        .and_then(Value::as_str)
        .or_else(|| payload.get("kind").and_then(Value::as_str))
        .unwrap_or("link");
    let kind = match kind_raw.trim().to_ascii_lowercase().as_str() {
        "link" => "link".to_string(),
        "unlink" => "unlink".to_string(),
        _ => {
            return Err(DomainError::BadData(
                "Invalid monitor template change kind. Expected \"link\" or \"unlink\"."
                    .to_string(),
            ));
        }
    };
    let apply_template_settings = settings_obj
        .and_then(|s| s.get("applyTemplateSettings"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let clear_template_settings = settings_obj
        .and_then(|s| s.get("clearTemplateSettings"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let delete_template_when_done = settings_obj
        .and_then(|s| s.get("deleteTemplateWhenDone"))
        .and_then(Value::as_bool)
        .or_else(|| {
            payload
                .get("deleteTemplateWhenDone")
                .and_then(Value::as_bool)
        })
        .unwrap_or(false);

    if kind == "link" && !has_template {
        return Err(DomainError::BadData(
            "Pick the template to link the monitors to, then try again.".to_string(),
        ));
    }
    if delete_template_when_done && (kind != "unlink" || !has_template) {
        return Err(DomainError::BadData(
            "Only a change that unlinks a template's monitors can delete the template when it is done."
                .to_string(),
        ));
    }
    let sync = settings_obj
        .and_then(|s| s.get("sync")?.as_object())
        .map(parse_template_sync_settings)
        .transpose()?;
    if sync.is_some() && kind != "link" {
        return Err(DomainError::BadData(
            "A change either unlinks a template's monitors or syncs them, not both.".to_string(),
        ));
    }

    Ok(MonitorTemplateChangeSettings {
        kind,
        apply_template_settings: apply_template_settings || sync.is_some(),
        clear_template_settings,
        delete_template_when_done,
        sync,
    })
}

/// Reads what a sync writes. A change leaves each monitor what it watches unless it is told not
/// to: it is asked for by a person, for thousands of monitors, and cannot be undone.
fn parse_template_sync_settings(
    sync: &Map<String, Value>,
) -> Result<MonitorTemplateSyncSettings, DomainError> {
    Ok(MonitorTemplateSyncSettings {
        fields: parse_template_sync_fields(sync)?,
        keep_own_targets: sync.get("keepOwnTargets") != Some(&Value::Bool(false)),
    })
}

/// Whose target a sync route leaves a monitor with. A caller that does not say gets what the
/// routes always did: the template's, but for the fields that the template protects.
pub fn asked_targets(payload: &Map<String, Value>) -> Targets {
    if payload.get("keepOwnTargets") == Some(&Value::Bool(true)) {
        Targets::OfTheMonitor
    } else {
        Targets::OfTheTemplate
    }
}

/// Whether a line of a change's results is worth reading: a monitor that was left out, failed or
/// was not reached, with why. The others are counted.
pub(crate) fn is_worth_a_line(line: &&Value) -> bool {
    let outcome = line.get("outcome").and_then(Value::as_str);
    matches!(outcome, Some("skipped" | "failed" | "notReached"))
}

/// Serializes `MonitorTemplateChangeRecord` into Node's `MonitorTemplateChangeView` JSON.
pub fn serialize_template_change_view(
    change: &MonitorTemplateChangeRecord,
    include_all_lines: bool,
) -> Value {
    let all_lines = &change.results;
    let limit = if include_all_lines {
        usize::MAX
    } else {
        TEMPLATE_CHANGE_DEFAULT_LINES_LIMIT
    };
    let mut worth_a_line = all_lines.iter().filter(is_worth_a_line);
    let lines: Vec<Value> = worth_a_line.by_ref().take(limit).cloned().collect();
    let is_truncated = worth_a_line.next().is_some();

    let mut changed = 0u64;
    let mut unchanged = 0u64;
    let mut skipped = 0u64;
    let mut failed = 0u64;
    let mut not_reached = 0u64;
    for entry in all_lines {
        match entry.get("outcome").and_then(Value::as_str) {
            Some("changed") => changed += 1,
            Some("unchanged") => unchanged += 1,
            Some("skipped") => skipped += 1,
            Some("failed") => failed += 1,
            Some("notReached") => not_reached += 1,
            _ => {}
        }
    }
    let processed = changed + unchanged + skipped + failed + not_reached;
    let retryable_count = failed + not_reached;
    let total = u64::try_from(change.target_monitor_ids.len()).unwrap_or(0);

    let progress = change.progress.clone().unwrap_or_else(|| {
        json!({
            "total": total,
            "processed": processed,
            "changed": changed,
            "unchanged": unchanged,
            "skipped": skipped,
            "failed": failed,
            "notReached": not_reached,
            "resolvedIncidents": 0,
            "resolvedAlerts": 0,
        })
    });

    let mut out = Map::new();
    out.insert("id".to_string(), Value::String(change.id.clone()));
    out.insert("status".to_string(), Value::String(change.status.clone()));
    out.insert("settings".to_string(), change.settings.as_json());
    if !change.monitor_template_id.is_empty() {
        out.insert(
            "monitorTemplateId".to_string(),
            Value::String(change.monitor_template_id.clone()),
        );
    }
    if let Some(name) = &change.monitor_template_name {
        out.insert(
            "monitorTemplateName".to_string(),
            Value::String(name.clone()),
        );
    }
    out.insert("progress".to_string(), progress);
    out.insert("lines".to_string(), Value::Array(lines));
    out.insert("isLinesTruncated".to_string(), Value::Bool(is_truncated));
    if let Some(err) = &change.error {
        out.insert("error".to_string(), Value::String(err.clone()));
    }
    out.insert(
        "isStopRequested".to_string(),
        Value::Bool(change.stop_requested_at_ms.is_some()),
    );
    out.insert("retryableCount".to_string(), json!(retryable_count));
    out.insert(
        "isTemplateDeleted".to_string(),
        Value::Bool(change.is_template_deleted),
    );
    for (key, value) in [
        ("networkAlertPolicyId", &change.network_alert_policy_id),
        ("networkAlertPolicyName", &change.network_alert_policy_name),
    ] {
        if let Some(value) = value {
            out.insert(key.to_string(), Value::String(value.clone()));
        }
    }
    if let Some(linked) = change.template_still_linked_count {
        out.insert("templateStillLinkedCount".to_string(), json!(linked));
    }
    if let Some(reason) = &change.template_delete_error {
        out.insert("templateDeleteError".to_string(), json!(reason));
    }
    if let Some(aid) = &change.auto_import_rule_id {
        out.insert("autoImportRuleId".to_string(), Value::String(aid.clone()));
    }
    if let Some(aname) = &change.auto_import_rule_name {
        out.insert(
            "autoImportRuleName".to_string(),
            Value::String(aname.clone()),
        );
    }
    out.insert(
        "isAutoImportRulePointed".to_string(),
        Value::Bool(change.is_auto_import_rule_pointed),
    );
    if let Some(left) = change.auto_import_rule_monitors_left_count {
        out.insert("autoImportRuleMonitorsLeftCount".to_string(), json!(left));
    }
    if let Some(reason) = &change.auto_import_rule_error {
        out.insert("autoImportRuleError".to_string(), json!(reason));
    }
    if let Some(ms) = change.created_at_ms {
        out.insert("createdAt".to_string(), Value::String(iso_ms(ms)));
    }
    if let Some(ms) = change.started_at_ms {
        out.insert("startedAt".to_string(), Value::String(iso_ms(ms)));
    }
    if let Some(ms) = change.completed_at_ms {
        out.insert("completedAt".to_string(), Value::String(iso_ms(ms)));
    }
    Value::Object(out)
}

/// Extracts unique hostnames from `Monitor.monitorSteps` JSON for cloud resource matching.
pub fn extract_hosts_from_monitor_steps(steps: Option<&Value>) -> Vec<String> {
    let mut hosts = Vec::new();
    let mut seen = HashSet::new();
    if let Some(val) = steps {
        walk_monitor_steps_for_hosts(val, &mut seen, &mut hosts);
    }
    hosts.truncate(10);
    hosts
}

pub(super) fn walk_monitor_steps_for_hosts(
    val: &Value,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    if out.len() >= 10 {
        return;
    }
    match val {
        Value::String(s) => {
            if let Some(host) = extract_host_from_string(s) {
                if seen.insert(host.clone()) {
                    out.push(host);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_monitor_steps_for_hosts(item, seen, out);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "monitorDestination"
                        | "hostname"
                        | "host"
                        | "url"
                        | "value"
                        | "monitorStepsInstanceArray"
                        | "data"
                ) {
                    walk_monitor_steps_for_hosts(v, seen, out);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn extract_host_from_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    let bare = trimmed.trim_start_matches('[').trim_end_matches(']');
    if let Ok(address) = bare.parse::<IpAddr>() {
        return Some(address.to_string());
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if let Some(h) = parsed.host_str() {
            let norm = h.trim_end_matches('.').to_ascii_lowercase();
            if !norm.is_empty() {
                return Some(norm);
            }
        }
    }
    if trimmed.contains('.') && !trimmed.contains(' ') && !trimmed.contains('/') {
        let host = trimmed.split(':').next().unwrap_or(trimmed);
        let norm = host.trim_end_matches('.').to_ascii_lowercase();
        if !norm.is_empty()
            && norm
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            return Some(norm);
        }
    }
    None
}

/// Production `ProbeNotifier` implementing Node's `MonitorService.refreshMonitorCurrentStatus`
/// directly over `CoreStore` (`#14075`, `#14036`): checks open `MonitorStatusTimeline` rows
/// (`endsAt IS NULL ORDER BY startsAt DESC LIMIT 2`); if exactly 1 open row exists and differs
/// from `Monitor.currentMonitorStatusId`, repairs `Monitor.currentMonitorStatusId` and returns `{}`.
#[derive(Debug)]
pub struct StoreMonitorRefresher {
    pub(super) store: Arc<dyn CoreStore>,
}

impl StoreMonitorRefresher {
    /// Creates a `StoreMonitorRefresher` backed by `store`.
    pub fn new(store: Arc<dyn CoreStore>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl ProbeNotifier for StoreMonitorRefresher {
    async fn trigger_monitor_refresh(
        &self,
        _project_id: &str,
        monitor_id: &str,
    ) -> Result<Value, DomainError> {
        refresh_monitor_current_status(self.store.as_ref(), monitor_id).await?;
        Ok(json!({}))
    }
}

/// Repairs drifted `Monitor.currentMonitorStatusId` from open `MonitorStatusTimeline` rows
/// matching Node's `MonitorService.refreshMonitorCurrentStatus`.
pub async fn refresh_monitor_current_status(
    store: &dyn CoreStore,
    monitor_id: &str,
) -> Result<(), DomainError> {
    let Some(monitor) = store.get_monitor(monitor_id).await? else {
        return Ok(());
    };
    // Several are as good as none: nothing tells which of them is current.
    let open = statuses_of_open_events(store, monitor_id).await?;
    let current = &monitor.current_monitor_status_id;
    if let [status] = open.as_slice() {
        if status.eq_ignore_ascii_case(current) {
            return Ok(());
        }
        store.set_current_monitor_status(monitor_id, status).await?;
        if let (Some(pool), Ok(monitor)) = (store.pg_pool(), Uuid::parse_str(monitor_id)) {
            follow_monitor_status(pool, &[monitor]).await;
        }
    }
    Ok(())
}

/// The statuses of a monitor's events that have not ended, two at most. In PostgreSQL only these are
/// read: each event keeps the check that made it, and a monitor may have thousands.
async fn statuses_of_open_events(
    store: &dyn CoreStore,
    monitor_id: &str,
) -> Result<Vec<String>, DomainError> {
    let (Some(pool), Ok(monitor)) = (store.pg_pool(), Uuid::parse_str(monitor_id)) else {
        let rows = store.list_monitor_timeline(monitor_id).await?;
        let open = rows.into_iter().filter(|row| row.ends_at_ms.is_none());
        return Ok(open.map(|row| row.monitor_status_id).take(2).collect());
    };
    let open: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorStatusId" FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL
           LIMIT 2"#,
    )
    .bind(monitor)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    Ok(open.iter().map(Uuid::to_string).collect())
}

/// Formats `SeriesOpenRecords` request validation errors matching Node's `MonitorSeriesOpenRecords.ts`.
pub fn parse_series_open_records_request(
    payload: &Map<String, Value>,
) -> Result<(String, &'static str, Vec<String>), DomainError> {
    let monitor_id = payload
        .get("monitorId")
        .and_then(Value::as_str)
        .and_then(|s| uuid::Uuid::parse_str(s.trim()).ok())
        .map(|u| u.to_string())
        .ok_or_else(|| {
            DomainError::BadData("The request must name the monitor by its id.".to_string())
        })?;
    let kind = match payload.get("kind").and_then(Value::as_str) {
        Some("Incident") => "Incident",
        Some("Alert") => "Alert",
        _ => {
            return Err(DomainError::BadData(
                "The request must name the kind of record: Incident or Alert.".to_string(),
            ));
        }
    };
    let Some(fps_arr) = payload.get("fingerprints").and_then(Value::as_array) else {
        return Err(DomainError::BadData(
            "The request must name the series by their fingerprints.".to_string(),
        ));
    };
    if fps_arr.len() > 100 {
        return Err(DomainError::BadData(
            "A request may name at most 100 series.".to_string(),
        ));
    }
    let mut fingerprints = Vec::with_capacity(fps_arr.len());
    for item in fps_arr {
        let Some(fp) = item.as_str().map(str::trim) else {
            return Err(DomainError::BadData(
                "Each series' fingerprint must be text of 1 to 256 characters.".to_string(),
            ));
        };
        if fp.is_empty() || fp.len() > 256 {
            return Err(DomainError::BadData(
                "Each series' fingerprint must be text of 1 to 256 characters.".to_string(),
            ));
        }
        fingerprints.push(fp.to_string());
    }
    Ok((monitor_id, kind, fingerprints))
}

/// Validates `{ monitorIds: UUID[] }` for `POST /monitor/list-telemetry`.
pub fn parse_list_telemetry_monitor_ids(
    payload: &Map<String, Value>,
) -> Result<Vec<String>, DomainError> {
    let Some(arr) = payload.get("monitorIds").and_then(Value::as_array) else {
        return Err(DomainError::BadData(
            "Send the monitors to read as monitorIds, a list of monitor IDs.".to_string(),
        ));
    };
    if arr.len() > 100 {
        return Err(DomainError::BadData(
            "Ask about at most 100 monitors at once.".to_string(),
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(DomainError::BadData(
                "Each monitor ID must be a UUID.".to_string(),
            ));
        };
        let Ok(u) = uuid::Uuid::parse_str(s.trim()) else {
            return Err(DomainError::BadData(
                "Each monitor ID must be a UUID.".to_string(),
            ));
        };
        out.push(u.to_string());
    }
    Ok(out)
}

/// Snapshot of a `Monitor` row captured before update so `MonitorLifecycleHooks`
/// can auto-resolve open incidents and alerts when criteria/templates are removed
/// or when a monitor is disabled or archived (`#14433`).
#[derive(Debug, Clone)]
pub(super) struct MonitorUpdateSnapshot {
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) name: String,
    pub(super) monitor_template_id: Option<Uuid>,
    pub(super) monitor_steps: Option<Value>,
    pub(super) disable_active_monitoring: bool,
    pub(super) is_archived: bool,
}

/// A write of monitors that may leave open what they have opened.
struct MonitorWrite {
    changed_at: DateTime<Utc>,
    new_steps: Option<Value>,
    /// The template the write gives the monitors, or takes from them; nothing when it writes none.
    written_template: Option<Option<Uuid>>,
    sets_disabled: bool,
    sets_archived: bool,
    /// The person who makes it.
    person: Option<String>,
}

/// The names that the notes of one write give, each read once.
#[derive(Default)]
struct NamesOfWrite {
    /// Who makes it, as each project's feeds name them.
    person: HashMap<Uuid, MarkdownText>,
    templates: HashMap<Uuid, String>,
}

/// `ModelHooks` for `"Monitor"` handling monitor lifecycle transitions (`#14433`):
/// - When `disableActiveMonitoring` flips `false -> true` or `isArchived` flips `false -> true`,
///   auto-resolves open auto-resolvable incidents and alerts through `PgService`.
/// - When `monitorSteps` removes criteria or auto-resolve templates, auto-resolves open
///   incidents and alerts created by those removed criteria or templates through `PgService`.
///
/// What cannot be resolved right after the save is left to a job that the save queues
/// ([`super::left_open`]).
#[derive(Debug, Default)]
pub struct MonitorLifecycleHooks {
    /// Where the page of whoever changed the monitor is.
    dashboard_url: DashboardUrl,
}

/// Why nothing resolves what a monitor opened any more.
#[derive(Clone, Copy)]
enum Stranded {
    /// The monitor is not checked.
    Unchecked(Unchecked),
    /// The criteria that opened it is gone or, kept, no longer has it.
    ByCriteria { is_kept: bool },
}

impl MonitorLifecycleHooks {
    /// The hooks of a server whose dashboard is at `dashboard_url`.
    pub fn new(dashboard_url: DashboardUrl) -> Self {
        Self { dashboard_url }
    }

    /// The person `user_id` as a feed names them, or nobody.
    async fn named(
        &self,
        service: &PgService,
        user_id: Option<&str>,
        project_id: Uuid,
    ) -> MarkdownText {
        let project_id = project_id.to_string();
        let user_id = user_id.unwrap_or_default();
        feed::user_markdown(service, &self.dashboard_url, user_id, Some(&project_id))
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "Who changed a monitor could not be read, so what it opened is resolved without their name");
                MarkdownText::default()
            })
    }

    /// What `write` leaves open of the monitor that is as `before` until then, and why.
    async fn left_open_by(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        write: &MonitorWrite,
        before: MonitorUpdateSnapshot,
        names: &mut NamesOfWrite,
    ) -> LeftOpen {
        let mut left = LeftOpen {
            project_id: before.project_id,
            monitor_id: before.id,
            changed_at: write.changed_at,
            records: Vec::new(),
        };
        for (of, why) in write.strands(&before) {
            if of.is_empty() {
                continue;
            }
            let by = match names.person.entry(before.project_id) {
                Entry::Occupied(named) => named.into_mut(),
                Entry::Vacant(unread) => {
                    let person = write.person.as_deref();
                    unread.insert(self.named(ctx.service, person, before.project_id).await)
                }
            };
            let [incident_cause, alert_cause] = match why {
                Stranded::Unchecked(unchecked) => [true, false].map(|is_incident| {
                    unchecked_root_cause(is_incident, unchecked, &before.name, by)
                }),
                Stranded::ByCriteria { is_kept } => {
                    let (because, template_name) = reason_of_write(
                        pool,
                        before.monitor_template_id,
                        write.written_template,
                        &mut names.templates,
                    )
                    .await;
                    [true, false].map(|is_incident| {
                        criteria_replaced_root_cause(
                            is_incident,
                            because,
                            &before.name,
                            &template_name,
                            is_kept,
                            by,
                        )
                    })
                }
            };
            left.records.push(LeftRecords {
                of,
                incident_cause,
                alert_cause,
                is_by_criteria: matches!(why, Stranded::ByCriteria { .. }),
            });
        }
        left
    }
}

impl MonitorWrite {
    /// What the monitor that is as `before` until the write can no longer resolve itself after it,
    /// and why.
    fn strands(&self, before: &MonitorUpdateSnapshot) -> Vec<(AutoResolveTemplateIds, Stranded)> {
        let (steps, after) = (before.monitor_steps.as_ref(), self.new_steps.as_ref());
        let mut stranded = Vec::new();
        if after.is_some() {
            let removed = auto_resolve_templates_of_criteria_removed(steps, after);
            let kept = auto_resolve_templates_of_templates_removed(steps, after);
            stranded.push((removed, Stranded::ByCriteria { is_kept: false }));
            stranded.push((kept, Stranded::ByCriteria { is_kept: true }));
        }
        // Last: what the criteria that are still there would have resolved.
        let unchecked = if self.sets_archived && !before.is_archived {
            Some(Unchecked::Archived)
        } else if self.sets_disabled && !before.disable_active_monitoring {
            Some(Unchecked::TurnedOff)
        } else {
            None
        };
        if let Some(unchecked) = unchecked {
            let all = extract_auto_resolve_templates(after.or(steps));
            stranded.push((all, Stranded::Unchecked(unchecked)));
        }
        stranded
    }
}

/// Registers [`MonitorLifecycleHooks`] on `"Monitor"`.
///
/// Wire into `ou-domain-core/src/hooks.rs::register_model_hooks_with_billing`:
/// `crate::monitor_lifecycle::register_monitor_lifecycle_hooks(registry)?;`
#[cfg(any(test, feature = "testkit"))]
pub fn register_monitor_lifecycle_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register("Monitor", Arc::new(MonitorLifecycleHooks::default()))
}

#[async_trait]
impl ModelHooks for MonitorLifecycleHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_steps = update_by.data.contains_key("monitorSteps");
        let sets_disabled = update_by
            .data
            .get("disableActiveMonitoring")
            .and_then(Value::as_bool);
        let sets_archived = update_by.data.get("isArchived").and_then(Value::as_bool);

        if !touches_steps && sets_disabled != Some(true) && sets_archived != Some(true) {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };

        let mut select = Map::new();
        for col in [
            "_id",
            "projectId",
            "name",
            "monitorTemplateId",
            "monitorSteps",
            "disableActiveMonitoring",
            "isArchived",
        ] {
            select.insert(col.to_string(), Value::Bool(true));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let mut before = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(id) = row
                .get("_id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            let Some(project_id) = row
                .get("projectId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            before.push(MonitorUpdateSnapshot {
                id,
                project_id,
                name: row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Monitor")
                    .to_string(),
                monitor_template_id: row.get("monitorTemplateId").and_then(uuid_of),
                monitor_steps: row.get("monitorSteps").cloned(),
                disable_active_monitoring: row
                    .get("disableActiveMonitoring")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                is_archived: row
                    .get("isArchived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }

        let write = MonitorWrite {
            changed_at: Utc::now(),
            new_steps: touches_steps
                .then(|| update_by.data.get("monitorSteps").cloned())
                .flatten(),
            written_template: update_by.data.get("monitorTemplateId").map(uuid_of),
            sets_disabled: sets_disabled == Some(true),
            sets_archived: sets_archived == Some(true),
            person: update_by.props.user_id.clone(),
        };
        let mut names = NamesOfWrite::default();
        let mut left_open = Vec::new();
        for monitor in before {
            let left = self
                .left_open_by(ctx, pool, &write, monitor, &mut names)
                .await;
            if !left.records.is_empty() {
                update_by.jobs.insert(left.monitor_id, left.job());
                left_open.push(left);
            }
        }
        if left_open.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(left_open),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(left_open) = on_update.carry_forward.take::<Vec<LeftOpen>>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        for left in left_open {
            if !updated_ids.contains(&left.monitor_id) {
                continue;
            }
            let undone = StepsLeft::default();
            left.resolve(pool, ctx.service, None, &undone).await;
            if let Some(job) = on_update.update_by.jobs.get(&left.monitor_id) {
                settle(pool, job, &undone).await;
            }
        }
        Ok(())
    }
}

fn uuid_of(id: &Value) -> Option<Uuid> {
    relation_id::read(id).and_then(|id| Uuid::parse_str(&id).ok())
}

/// Why a write took criteria off a monitor, and the name of the template that its note gives: what
/// the change of template says that the write belongs to, else what the write says itself
/// (`MonitorCriteriaReplaced.getReasonOfWrite`).
async fn reason_of_write(
    pool: &PgPool,
    template_before: Option<Uuid>,
    written_template: Option<Option<Uuid>>,
    names: &mut HashMap<Uuid, String>,
) -> (CriteriaReplacedBecause, String) {
    if let Some(change) = running_criteria_change() {
        return (change.because, change.template_name.clone());
    }
    let (because, template) = match (written_template, template_before) {
        (Some(Some(linked)), before) if before != Some(linked) => {
            (CriteriaReplacedBecause::LinkedToTemplate, linked)
        }
        (Some(None), Some(unlinked)) => (CriteriaReplacedBecause::ClearedOnUnlink, unlinked),
        _ => return (CriteriaReplacedBecause::CriteriaChanged, String::new()),
    };
    if let Some(name) = names.get(&template) {
        return (because, name.clone());
    }
    let name =
        sqlx::query_scalar(r#"SELECT "templateName" FROM "MonitorTemplate" WHERE "_id" = $1"#)
            .bind(template)
            .fetch_one(pool)
            .await;
    match name {
        Ok(name) => (because, names.entry(template).or_insert(name).clone()),
        Err(error) => {
            tracing::warn!(%template, %error, "a monitor's notes do not name its template");
            (CriteriaReplacedBecause::CriteriaChanged, String::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::MonitorRecord;
    use serde_json::json;

    #[test]
    fn template_sync_change_settings_serialization_and_host_extraction_cover_all_branches() {
        // build_monitor_steps_for_template_sync: missing steps, non-array steps, excluded fields, Network Device rebind, target monitor address preservation
        assert!(build_monitor_steps_for_template_sync(
            "Website",
            None,
            None,
            None,
            Targets::OfTheTemplate
        )
        .is_err());
        assert_eq!(
            build_monitor_steps_for_template_sync(
                "Website",
                Some(&json!({"raw": 1})),
                None,
                None,
                Targets::OfTheTemplate
            )
            .ok(),
            Some(json!({"raw": 1}))
        );

        let template_steps = json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "id": "step-1",
                        "monitorDestination": {"_type": "URL", "value": "https://template.example.com/health"},
                        "doNotSyncFields": ["monitorDestination"]
                    }
                }]
            }
        });
        let current_steps = json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "id": "step-1",
                        "monitorDestination": {"_type": "URL", "value": "https://device-01.internal/health"}
                    }
                }]
            }
        });
        assert!(build_monitor_steps_for_template_sync(
            "",
            Some(&template_steps),
            Some(&current_steps),
            None,
            Targets::OfTheTemplate,
        )
        .is_err());
        let synced_web = build_monitor_steps_for_template_sync(
            "Website",
            Some(&template_steps),
            Some(&current_steps),
            Some("dev-1"),
            Targets::OfTheTemplate,
        );
        assert!(synced_web.is_ok());

        let net_steps = json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "id": "step-net",
                        "networkDeviceMonitor": {"networkDeviceId": "old-dev"}
                    }
                }]
            }
        });
        assert!(build_monitor_steps_for_template_sync(
            "Network Device",
            Some(&net_steps),
            Some(&net_steps),
            Some("dev-99"),
            Targets::OfTheTemplate,
        )
        .is_ok());

        // apply_template_fields_to_monitor
        let tpl = MonitorTemplateRecord {
            id: "tpl-1".to_string(),
            project_id: "proj-1".to_string(),
            name: "Web Tpl".to_string(),
            monitor_type: "Website".to_string(),
            monitor_steps: Some(template_steps.clone()),
            monitoring_interval: Some("*/5 * * * *".to_string()),
            minimum_probe_agreement: Some(2),
            label_ids: vec!["lbl-1".to_string()],
            custom_fields: Some(json!({"env": "prod"})),
            last_synced_at_ms: None,
            linked_monitor_ids: Vec::new(),
        };
        let mut mon = MonitorRecord {
            id: "mon-1".to_string(),
            project_id: "proj-1".to_string(),
            name: "Mon 1".to_string(),
            monitor_type: "Website".to_string(),
            monitor_steps: Some(current_steps),
            network_device_id: Some("dev-1".to_string()),
            ..MonitorRecord::default()
        };
        let res = apply_template_fields_to_monitor(
            &tpl,
            &mut mon,
            &[
                "monitorSteps".to_string(),
                "monitoringInterval".to_string(),
                "minimumProbeAgreement".to_string(),
                "labels".to_string(),
                "customFields".to_string(),
            ],
        );
        assert!(res.is_ok());
        assert_eq!(mon.monitoring_interval.as_deref(), Some("*/5 * * * *"));
        assert_eq!(mon.minimum_probe_agreement, Some(2));
        assert_eq!(mon.label_ids, vec!["lbl-1"]);

        // All probes must agree, and no labels: a monitor gets that too. It keeps its interval.
        let empty = MonitorTemplateRecord {
            monitoring_interval: None,
            minimum_probe_agreement: None,
            label_ids: Vec::new(),
            ..tpl.clone()
        };
        let fields = ["monitoringInterval", "minimumProbeAgreement", "labels"];
        let fields = fields.map(str::to_string);
        assert!(apply_template_fields_to_monitor(&empty, &mut mon, &fields).is_ok());
        assert_eq!(mon.monitoring_interval.as_deref(), Some("*/5 * * * *"));
        assert_eq!(mon.minimum_probe_agreement, None);
        assert_eq!(mon.label_ids, Vec::<String>::new());

        // parse_template_change_settings: link, unlink + delete, errors
        let link_ok = parse_template_change_settings(
            json!({"settings": {"kind": "link", "applyTemplateSettings": true}})
                .as_object()
                .unwrap_or(&Map::new()),
            true,
        );
        assert!(link_ok.is_ok());
        assert!(parse_template_change_settings(
            json!({"settings": {"kind": "link"}})
                .as_object()
                .unwrap_or(&Map::new()),
            false,
        )
        .is_err());
        assert!(parse_template_change_settings(
            json!({"settings": {"kind": "link", "deleteTemplateWhenDone": true}})
                .as_object()
                .unwrap_or(&Map::new()),
            true,
        )
        .is_err());
        assert!(parse_template_change_settings(
            json!({"settings": {"kind": "bogus"}})
                .as_object()
                .unwrap_or(&Map::new()),
            true,
        )
        .is_err());
        let unlink_del = parse_template_change_settings(
            json!({"settings": {"kind": "unlink", "clearTemplateSettings": true, "deleteTemplateWhenDone": true}})
                .as_object()
                .unwrap_or(&Map::new()),
            true,
        );
        assert!(unlink_del.is_ok());

        // serialize_template_change_view
        let change = MonitorTemplateChangeRecord {
            id: "chg-1".to_string(),
            project_id: "proj-1".to_string(),
            monitor_template_id: "tpl-1".to_string(),
            monitor_template_name: Some("Web Tpl".to_string()),
            status: "completed".to_string(),
            settings: MonitorTemplateChangeSettings {
                kind: "link".to_string(),
                apply_template_settings: true,
                clear_template_settings: false,
                delete_template_when_done: false,
                sync: None,
            },
            target_monitor_ids: vec!["m1".to_string(), "m2".to_string(), "m3".to_string()],
            results: vec![
                json!({"outcome": "changed"}),
                json!({"outcome": "unchanged"}),
                json!({"outcome": "skipped"}),
                json!({"outcome": "failed"}),
                json!({"outcome": "notReached"}),
            ],
            progress: None,
            error: Some("partial".to_string()),
            stop_requested_at_ms: Some(1_700_000_000_000),
            is_template_deleted: false,
            auto_import_rule_id: Some("air-1".to_string()),
            auto_import_rule_name: Some("Rule 1".to_string()),
            network_alert_policy_id: None,
            network_alert_policy_name: None,
            created_at_ms: Some(1_700_000_000_000),
            started_at_ms: Some(1_700_000_001_000),
            completed_at_ms: Some(1_700_000_002_000),
            ..MonitorTemplateChangeRecord::default()
        };
        let view = serialize_template_change_view(&change, false);
        assert_eq!(view["retryableCount"], 2);
        assert_eq!(view["isStopRequested"], true);
        assert_eq!(view["progress"]["changed"], 1);

        // extract_hosts_from_monitor_steps
        let hosts = extract_hosts_from_monitor_steps(Some(&json!({
            "monitorStepsInstanceArray": [
                {"monitorDestination": "https://api.acme.example:8443/v1"},
                {"hostname": "db.internal.example"},
                {"url": "http://192.0.2.10/ping"}
            ]
        })));
        assert!(hosts.iter().any(|h| h == "api.acme.example"));
        assert!(hosts.iter().any(|h| h == "db.internal.example"));
    }

    #[test]
    fn the_host_of_a_destination_is_a_name_or_an_address() {
        for (destination, host) in [
            ("https://Shop.example.com:8443/cart", "shop.example.com"),
            ("shop.example.com:8443", "shop.example.com"),
            ("Shop.example.com.", "shop.example.com"),
            ("192.0.2.7", "192.0.2.7"),
            ("192.0.2.7:8443", "192.0.2.7"),
            ("2001:db8::5", "2001:db8::5"),
            ("[2001:DB8::5]", "2001:db8::5"),
        ] {
            assert_eq!(
                extract_host_from_string(destination).as_deref(),
                Some(host),
                "{destination}"
            );
        }
        assert_eq!(extract_host_from_string("not a host"), None);
    }

    #[tokio::test]
    async fn monitors_parity_lifecycle_resolve_records_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let mid = Uuid::new_v4();
        let inc_created = Uuid::new_v4();
        let inc_resolved = Uuid::new_v4();
        let inc_id = Uuid::new_v4();
        let alert_created = Uuid::new_v4();
        let alert_resolved = Uuid::new_v4();
        let alert_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'MonLife', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("mon-life-{pid}"))
        .execute(&pool)
        .await?;
        let mon_status = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Operational', $3, '#00ff00', TRUE, 1, 1, NOW(), NOW())"#,
        )
        .bind(mon_status)
        .bind(pid)
        .bind(format!("ms-{mon_status}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Web', $3, 'Website', $4, 1, NOW(), NOW())"#,
        )
        .bind(mid)
        .bind(pid)
        .bind(format!("web-{mid}"))
        .bind(mon_status)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "order", "isCreatedState", "isResolvedState", "color", "version", "createdAt", "updatedAt")
               VALUES ($1, $3, 'Created', $4, 1, TRUE, FALSE, '#ff0000', 1, NOW(), NOW()),
                      ($2, $3, 'Resolved', $5, 2, FALSE, TRUE, '#00ff00', 1, NOW(), NOW())"#,
        )
        .bind(inc_created)
        .bind(inc_resolved)
        .bind(pid)
        .bind(format!("ic-{inc_created}"))
        .bind(format!("ir-{inc_resolved}"))
        .execute(&pool)
        .await?;
        let inc_sev = Uuid::new_v4();
        let alert_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Critical', $3, '#ff0000', 1, 1, NOW(), NOW())"#,
        )
        .bind(inc_sev)
        .bind(pid)
        .bind(format!("is-{inc_sev}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdCriteriaId", "createdIncidentTemplateId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Down', $3, $4, $5, 'crit-1', 'tpl-1', 1, NOW(), NOW())"#,
        )
        .bind(inc_id)
        .bind(pid)
        .bind(format!("inc-{inc_id}"))
        .bind(inc_created)
        .bind(inc_sev)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(inc_id)
            .bind(mid)
            .execute(&pool)
            .await?;

        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "order", "isCreatedState", "isResolvedState", "color", "version", "createdAt", "updatedAt")
               VALUES ($1, $3, 'Created', 1, TRUE, FALSE, '#ff0000', 1, NOW(), NOW()),
                      ($2, $3, 'Resolved', 2, FALSE, TRUE, '#00ff00', 1, NOW(), NOW())"#,
        )
        .bind(alert_created)
        .bind(alert_resolved)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Critical', $3, '#ff0000', 1, 1, NOW(), NOW())"#,
        )
        .bind(alert_sev)
        .bind(pid)
        .bind(format!("as-{alert_sev}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "monitorId", "createdCriteriaId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Alert Down', $3, $4, $5, 'crit-1', 1, NOW(), NOW())"#,
        )
        .bind(alert_id)
        .bind(pid)
        .bind(alert_created)
        .bind(alert_sev)
        .bind(mid)
        .execute(&pool)
        .await?;

        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let mut templates = AutoResolveTemplateIds::default();
        templates
            .incidents
            .insert("crit-1".to_string(), vec!["tpl-1".to_string()]);
        templates
            .alerts
            .insert("crit-1".to_string(), vec!["atpl-1".to_string()]);
        let open = OpenRecords {
            project_id: pid,
            monitor_id: mid,
            of: &templates,
            own: None,
            not_resolved_since: None,
        };
        let (why, left) = ("monitor disabled", StepsLeft::default());
        let resolved = open.resolve(&pool, &service, (why, why), &left).await;
        assert_eq!((resolved.incidents, resolved.alerts), (1, 1));
        assert!(!left.are_any());

        let inc_timelines: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
        )
        .bind(inc_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(inc_timelines, 1);

        let alert_timelines: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AlertStateTimeline" WHERE "alertId" = $1"#)
                .bind(alert_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(alert_timelines, 1);
        Ok(())
    }

    #[tokio::test]
    async fn monitor_lifecycle_validators_and_hooks_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. parse_series_open_records_request validation branches
        let valid_mid = Uuid::new_v4().to_string();
        let empty = Map::new();
        assert!(parse_series_open_records_request(&empty).is_err());
        assert!(parse_series_open_records_request(
            json!({"monitorId": valid_mid, "kind": "Bogus", "fingerprints": ["a"]})
                .as_object()
                .ok_or("obj")?
        )
        .is_err());
        assert!(parse_series_open_records_request(
            json!({"monitorId": valid_mid, "kind": "Incident"})
                .as_object()
                .ok_or("obj")?
        )
        .is_err());
        let too_many_fps: Vec<String> = (0..101).map(|i| format!("fp-{i}")).collect();
        assert!(parse_series_open_records_request(
            json!({"monitorId": valid_mid, "kind": "Alert", "fingerprints": too_many_fps})
                .as_object()
                .ok_or("obj")?
        )
        .is_err());
        assert!(parse_series_open_records_request(
            json!({"monitorId": valid_mid, "kind": "Alert", "fingerprints": [123]})
                .as_object()
                .ok_or("obj")?
        )
        .is_err());
        assert!(parse_series_open_records_request(
            json!({"monitorId": valid_mid, "kind": "Alert", "fingerprints": [""]})
                .as_object()
                .ok_or("obj")?
        )
        .is_err());
        let (parsed_mid, parsed_kind, parsed_fps) = parse_series_open_records_request(
            json!({"monitorId": valid_mid, "kind": "Incident", "fingerprints": ["fp-1"]})
                .as_object()
                .ok_or("obj")?,
        )?;
        assert_eq!(parsed_mid, valid_mid);
        assert_eq!(parsed_kind, "Incident");
        assert_eq!(parsed_fps, vec!["fp-1"]);

        // 2. parse_list_telemetry_monitor_ids validation branches
        assert!(parse_list_telemetry_monitor_ids(&empty).is_err());
        let too_many_ids: Vec<String> = (0..101).map(|_| Uuid::new_v4().to_string()).collect();
        assert!(parse_list_telemetry_monitor_ids(
            json!({"monitorIds": too_many_ids})
                .as_object()
                .ok_or("obj")?
        )
        .is_err());
        assert!(parse_list_telemetry_monitor_ids(
            json!({"monitorIds": [42]}).as_object().ok_or("obj")?
        )
        .is_err());
        assert!(parse_list_telemetry_monitor_ids(
            json!({"monitorIds": ["not-a-uuid"]})
                .as_object()
                .ok_or("obj")?
        )
        .is_err());
        let ids_ok = parse_list_telemetry_monitor_ids(
            json!({"monitorIds": [valid_mid]})
                .as_object()
                .ok_or("obj")?,
        )?;
        assert_eq!(ids_ok, vec![valid_mid]);

        // 3. PG MonitorLifecycleHooks on_before_update + on_update_success (disable, archive, criteria removed, template removed)
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mut cfg = ou_db_pg::PgServiceConfig::default();
        register_monitor_lifecycle_hooks(&mut cfg.hooks)?;
        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            cfg,
        );
        let mon_table = find_table("Monitor").ok_or("Monitor table")?;

        let pid = Uuid::new_v4();
        let mid_dis = Uuid::new_v4();
        let mid_steps = Uuid::new_v4();
        let inc_created = Uuid::new_v4();
        let inc_resolved = Uuid::new_v4();
        let inc_sev = Uuid::new_v4();
        let inc_dis = Uuid::new_v4();
        let inc_steps = Uuid::new_v4();
        let inc_tpl = Uuid::new_v4();

        let steps_with_two = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-1",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [
                                    {
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": "crit-a",
                                            "createIncidents": true,
                                            "incidents": [{
                                                "id": "tpl-a",
                                                "autoResolveIncident": true
                                            }, {
                                                "id": "tpl-b",
                                                "autoResolveIncident": true
                                            }]
                                        }
                                    },
                                    {
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": "crit-b",
                                            "createIncidents": true,
                                            "incidents": [{
                                                "id": "tpl-c",
                                                "autoResolveIncident": true
                                            }]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        });
        let steps_after_removal = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-1",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "crit-a",
                                        "createIncidents": true,
                                        "incidents": [{
                                            "id": "tpl-a",
                                            "autoResolveIncident": true
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'LC Hooks', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("lch-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "order", "isCreatedState", "isResolvedState", "color", "version", "createdAt", "updatedAt")
               VALUES ($1, $3, 'Created', 'c', 1, TRUE, FALSE, '#ff0000', 1, NOW(), NOW()),
                      ($2, $3, 'Resolved', 'r', 2, FALSE, TRUE, '#00ff00', 1, NOW(), NOW())"#,
        )
        .bind(inc_created)
        .bind(inc_resolved)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'High', 'high', '#ff0000', 1, 1, NOW(), NOW())"#,
        )
        .bind(inc_sev)
        .bind(pid)
        .execute(&pool)
        .await?;

        let mon_status_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Operational', 'op', '#00ff00', TRUE, 1, 1, NOW(), NOW())"#,
        )
        .bind(mon_status_id)
        .bind(pid)
        .execute(&pool)
        .await?;

        for (mid, slug) in [(mid_dis, "m-dis"), (mid_steps, "m-steps")] {
            sqlx::query(
                r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring", "isArchived", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $3, 'Website', $4, $5, FALSE, FALSE, 1, NOW(), NOW())"#,
            )
            .bind(mid)
            .bind(pid)
            .bind(slug)
            .bind(mon_status_id)
            .bind(&steps_with_two)
            .execute(&pool)
            .await?;
        }

        for (iid, slug, mid, cid, tid) in [
            (inc_dis, "inc-dis", mid_dis, "crit-a", "tpl-a"),
            (inc_steps, "inc-steps", mid_steps, "crit-b", "tpl-c"),
            (inc_tpl, "inc-tpl", mid_steps, "crit-a", "tpl-b"),
        ] {
            sqlx::query(
                r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdCriteriaId", "createdIncidentTemplateId", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $3, $4, $5, $6, $7, 1, NOW(), NOW())"#,
            )
            .bind(iid)
            .bind(pid)
            .bind(slug)
            .bind(inc_created)
            .bind(inc_sev)
            .bind(cid)
            .bind(tid)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#,
            )
            .bind(iid)
            .bind(mid)
            .execute(&pool)
            .await?;
        }

        // Disable mid_dis -> triggers newly_disabled auto-resolve
        let mut upd_dis = Map::new();
        upd_dis.insert("disableActiveMonitoring".into(), json!(true));
        service
            .update_one_by_id(mon_table, mid_dis, upd_dis, None, &InteractionProps::root())
            .await?;

        // Remove crit-b & tpl-b from mid_steps -> triggers removed_criteria AND removed_templates auto-resolve
        let mut upd_steps = Map::new();
        upd_steps.insert("monitorSteps".into(), steps_after_removal);
        service
            .update_one_by_id(
                mon_table,
                mid_steps,
                upd_steps,
                None,
                &InteractionProps::root(),
            )
            .await?;

        // Archive mid_steps -> exercises newly_archived branch
        let mut upd_arch = Map::new();
        upd_arch.insert("isArchived".into(), json!(true));
        service
            .update_one_by_id(
                mon_table,
                mid_steps,
                upd_arch,
                None,
                &InteractionProps::root(),
            )
            .await?;

        let resolved_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "projectId" = $1"#,
        )
        .bind(pid)
        .fetch_one(&pool)
        .await?;
        assert!(resolved_count >= 3);
        Ok(())
    }

    #[tokio::test]
    async fn reason_of_write_resolves_linked_unlinked_and_missing_templates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let tpl_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'TplReason', $2, 1)"#,
        )
        .bind(pid)
        .bind(format!("tplreason-{}", &pid.to_string()[..8]))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate" (
                   "_id", "projectId", "templateName", "slug", "monitorType", "version"
               ) VALUES ($1, $2, 'HTTP Baseline', 'http-baseline', 'Website', 1)"#,
        )
        .bind(tpl_id)
        .bind(pid)
        .execute(&pool)
        .await?;

        let mut names = HashMap::new();
        assert_eq!(
            reason_of_write(&pool, None, Some(Some(tpl_id)), &mut names).await,
            (
                CriteriaReplacedBecause::LinkedToTemplate,
                "HTTP Baseline".to_string()
            )
        );
        // Second lookup hits `names` cache on unlink.
        assert_eq!(
            reason_of_write(&pool, Some(tpl_id), Some(None), &mut names).await,
            (
                CriteriaReplacedBecause::ClearedOnUnlink,
                "HTTP Baseline".to_string()
            )
        );
        // Unknown template UUID falls back to CriteriaChanged.
        assert_eq!(
            reason_of_write(&pool, None, Some(Some(Uuid::new_v4())), &mut names).await,
            (CriteriaReplacedBecause::CriteriaChanged, String::new())
        );
        assert_eq!(
            reason_of_write(&pool, Some(tpl_id), Some(Some(tpl_id)), &mut names).await,
            (CriteriaReplacedBecause::CriteriaChanged, String::new())
        );
        Ok(())
    }
}
