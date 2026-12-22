//! Monitor template step syncing and removed-criteria auto-resolution helpers.

use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use uuid::Uuid;

// ============================================================================
// Self-contained monitor template step/customFields/criteria helpers for workers
// (mirrors `ou-domain-core/src/monitors_parity.rs`, since `ou-workers` does
// not depend on `ou-domain-core`).
// ============================================================================

pub(super) fn worker_unwrap_container(val: &Value) -> Option<&Map<String, Value>> {
    let obj = val.as_object()?;
    if let Some(inner) = obj.get("value").and_then(Value::as_object) {
        Some(inner)
    } else if let Some(inner) = obj.get("data").and_then(Value::as_object) {
        Some(inner)
    } else {
        Some(obj)
    }
}

pub(super) fn worker_unwrap_container_mut(val: &mut Value) -> Option<&mut Map<String, Value>> {
    let obj = val.as_object_mut()?;
    if obj.get("value").is_some_and(Value::is_object) {
        obj.get_mut("value").and_then(Value::as_object_mut)
    } else if obj.get("data").is_some_and(Value::is_object) {
        obj.get_mut("data").and_then(Value::as_object_mut)
    } else {
        Some(obj)
    }
}

pub(super) fn worker_read_id(val: &Value) -> Option<&str> {
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(super) fn worker_expand_sync_paths(field: &str) -> Vec<String> {
    match field {
        "requestBody" => vec!["requestBody".to_string(), "requestBodyFormat".to_string()],
        "tlsClientAuthentication" => vec![
            "tlsClientCertificate".to_string(),
            "tlsClientKey".to_string(),
            "tlsClientKeyPassphrase".to_string(),
        ],
        "dnsMonitor.resolver" => vec![
            "dnsMonitor.hostname".to_string(),
            "dnsMonitor.port".to_string(),
        ],
        "sqlMonitor.connection" | "databaseMonitor.connection" => {
            let prefix = field.split('.').next().unwrap_or(field);
            [
                "databaseType",
                "host",
                "port",
                "databaseName",
                "username",
                "password",
                "useWindowsIntegratedAuthentication",
                "useSsl",
                "rejectUnauthorizedSsl",
            ]
            .iter()
            .map(|k| format!("{prefix}.{k}"))
            .collect()
        }
        "externalStatusPageMonitor.components" => vec![
            "externalStatusPageMonitor.componentGroupName".to_string(),
            "externalStatusPageMonitor.componentNames".to_string(),
            "externalStatusPageMonitor.componentName".to_string(),
        ],
        "kubernetesMonitor.resources" => vec![
            "kubernetesMonitor.resourceScope".to_string(),
            "kubernetesMonitor.resourceFilters".to_string(),
        ],
        "storageArrayMonitor.arrayIdentifier" => vec![
            "storageArrayMonitor.arrayIdentifier".to_string(),
            "storageArrayMonitor.storageSystem".to_string(),
        ],
        _ => vec![field.to_string()],
    }
}

pub(super) fn worker_preserve_path(
    target: &mut Map<String, Value>,
    source: &Map<String, Value>,
    path: &[&str],
) {
    let Some(&key) = path.first() else {
        return;
    };
    if path.len() == 1 {
        if let Some(val) = source.get(key) {
            target.insert(key.to_string(), val.clone());
        } else {
            target.remove(key);
        }
        return;
    }
    let source_child = source.get(key).and_then(Value::as_object);
    if !target.get(key).is_some_and(Value::is_object) {
        if source_child.is_none() {
            return;
        }
        target.insert(key.to_string(), Value::Object(Map::new()));
    }
    let empty = Map::new();
    let src_map = source_child.unwrap_or(&empty);
    if let Some(target_child) = target.get_mut(key).and_then(Value::as_object_mut) {
        worker_preserve_path(target_child, src_map, &path[1..]);
    }
}

pub(super) fn worker_replace_url_host(
    template_url: &str,
    device_host: &str,
) -> Result<String, String> {
    let trimmed = template_url.trim();
    let Some(scheme_end) = trimmed.find("://") else {
        return Err("A Website, API or SSL Certificate template's URL must start with http:// or https:// for each device's address to be put in it.".to_string());
    };
    let scheme = trimmed[..scheme_end].to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("A Website, API or SSL Certificate template's URL must start with http:// or https:// for each device's address to be put in it.".to_string());
    }
    let after_scheme = &trimmed[scheme_end + 3..];
    let rest_idx = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..rest_idx];
    let rest = &after_scheme[rest_idx..];
    let (user_info, host_and_port) = match authority.rfind('@') {
        Some(at) => (&authority[..=at], &authority[at + 1..]),
        None => ("", authority),
    };
    let (old_host, port) = if host_and_port.starts_with('[') {
        match host_and_port.find(']') {
            Some(c) => (&host_and_port[..=c], &host_and_port[c + 1..]),
            None => (host_and_port, ""),
        }
    } else if let Some(c) = host_and_port.find(':') {
        (&host_and_port[..c], &host_and_port[c..])
    } else {
        (host_and_port, "")
    };
    if old_host.contains("{{") || old_host.contains("}}") {
        return Err("This template's URL names its host with a variable, which is read when the check runs, so each device's address cannot take its place.".to_string());
    }
    if old_host.is_empty() || old_host == "[]" {
        return Err("Each device's address takes the place of the host in the template's URL, and this URL has none.".to_string());
    }
    let clean_host = device_host
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(device_host.trim());
    if clean_host.is_empty() {
        return Err("This device has no address, so a monitor cannot check it.".to_string());
    }
    let url_host = if let Ok(IpAddr::V6(_)) = clean_host.parse::<IpAddr>() {
        format!("[{clean_host}]")
    } else {
        clean_host.to_string()
    };
    Ok(format!("{scheme}://{user_info}{url_host}{port}{rest}"))
}

pub(super) fn worker_read_url_from_step(step: &Value) -> Option<String> {
    let dest = worker_unwrap_container(step)?.get("monitorDestination")?;
    let s = dest
        .as_str()
        .or_else(|| dest.get("value").and_then(Value::as_str))?;
    let trimmed = s.trim();
    if trimmed.contains("://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub(super) fn worker_read_url_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let scheme_end = trimmed.find("://")?;
    let after_scheme = &trimmed[scheme_end + 3..];
    let rest_idx = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..rest_idx];
    let host_and_port = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    let host = if host_and_port.starts_with('[') {
        let closing = host_and_port.find(']')?;
        &host_and_port[1..closing]
    } else if let Some(c) = host_and_port.find(':') {
        &host_and_port[..c]
    } else {
        host_and_port
    };
    if host.is_empty() || host.contains("{{") || host.contains("}}") {
        None
    } else {
        Some(host.to_string())
    }
}

/// Target-preserving monitor step merge for `MonitorTemplate:RunTemplateChanges`.
pub fn worker_build_synced_steps(
    monitor_type: &str,
    template_steps: &Value,
    current_steps: Option<&Value>,
    auto_provisioned_network_device_id: Option<&str>,
) -> Result<Value, String> {
    let empty_steps: Vec<Value> = Vec::new();
    let Some(tpl_arr) = worker_unwrap_container(template_steps)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    else {
        return Ok(template_steps.clone());
    };
    let cur_arr: &[Value] = current_steps
        .and_then(worker_unwrap_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map_or(&empty_steps, Vec::as_slice);

    let mut result = template_steps.clone();
    if let Some(res_arr) = worker_unwrap_container_mut(&mut result)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for (idx, step_val) in res_arr.iter_mut().enumerate() {
            let Some(step_data) = worker_unwrap_container_mut(step_val) else {
                continue;
            };
            let excluded: Vec<String> = step_data
                .remove("doNotSyncFields")
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if excluded.is_empty() {
                continue;
            }
            let Some(tpl_step) = tpl_arr.get(idx) else {
                return Err("Cannot preserve fields because a template step cannot be matched to an existing monitor step.".to_string());
            };
            let tid = worker_unwrap_container(tpl_step)
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty());
            let unique_tid = tid.is_some_and(|id| {
                tpl_arr
                    .iter()
                    .filter(|c| {
                        worker_unwrap_container(c)
                            .and_then(|s| s.get("id"))
                            .and_then(Value::as_str)
                            == Some(id)
                    })
                    .count()
                    == 1
            });
            let matches: Vec<&Value> = cur_arr
                .iter()
                .filter(|c| {
                    tid.is_some()
                        && worker_unwrap_container(c)
                            .and_then(|s| s.get("id"))
                            .and_then(Value::as_str)
                            == tid
                })
                .collect();
            let matching = if matches.len() == 1 {
                Some(matches[0])
            } else if matches.is_empty() && tpl_arr.len() == 1 && cur_arr.len() == 1 {
                cur_arr.first()
            } else {
                None
            };
            let Some(matching_data) = matching.and_then(worker_unwrap_container) else {
                return Err("Cannot preserve fields because a template step cannot be matched to an existing monitor step. Match step IDs, or use a single-step template with a single-step monitor.".to_string());
            };
            if !unique_tid
                || !matching_data
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
            {
                return Err("Cannot preserve fields because a template step cannot be matched to an existing monitor step. Match step IDs, or use a single-step template with a single-step monitor.".to_string());
            }
            for field in &excluded {
                for path in worker_expand_sync_paths(field) {
                    let segs: Vec<&str> = path.split('.').collect();
                    worker_preserve_path(step_data, matching_data, &segs);
                }
            }
        }
    }

    let mt = monitor_type.trim();
    let provenance = auto_provisioned_network_device_id
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if mt == "Network Device" {
        let mut cur_ids: Vec<String> = Vec::new();
        for step in cur_arr {
            if let Some(id) = worker_unwrap_container(step)
                .and_then(|s| s.get("networkDeviceMonitor"))
                .and_then(|n| n.get("networkDeviceId"))
                .and_then(worker_read_id)
            {
                if !cur_ids.iter().any(|existing| existing == id) {
                    cur_ids.push(id.to_string());
                }
            }
        }
        let target_dev = if let Some(dev_id) = provenance {
            dev_id.to_string()
        } else if cur_ids.len() > 1 {
            return Err("Linked Network Device monitor must have exactly one distinct Network Device binding.".to_string());
        } else if let Some(only) = cur_ids.into_iter().next() {
            only
        } else {
            return Err(
                "Linked Network Device monitor has no Network Device binding to preserve."
                    .to_string(),
            );
        };

        if let Some(res_arr) = worker_unwrap_container_mut(&mut result)
            .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
            .and_then(Value::as_array_mut)
        {
            if res_arr.is_empty() {
                return Err("Monitor template monitor steps are required.".to_string());
            }
            for step in res_arr {
                let Some(ndm) = worker_unwrap_container_mut(step)
                    .and_then(|s| s.get_mut("networkDeviceMonitor"))
                    .and_then(Value::as_object_mut)
                else {
                    return Err("Monitor template contains a Network Device step without Network Device configuration.".to_string());
                };
                ndm.insert(
                    "networkDeviceId".to_string(),
                    Value::String(target_dev.clone()),
                );
            }
        }
    } else if provenance.is_some()
        && matches!(
            mt,
            "Ping" | "IP" | "Port" | "NTP" | "Website" | "API" | "SSL Certificate"
        )
    {
        let is_url = matches!(mt, "Website" | "API" | "SSL Certificate");
        if is_url {
            let host = cur_arr
                .iter()
                .find_map(|s| worker_read_url_from_step(s).and_then(|u| worker_read_url_host(&u)))
                .ok_or_else(|| {
                    "This monitor was made for a network device but its URL names no host, so a sync cannot tell which device to keep checking. Set its URL's host to the device's address, then sync again.".to_string()
                })?;
            if let Some(res_arr) = worker_unwrap_container_mut(&mut result)
                .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
                .and_then(Value::as_array_mut)
            {
                for step in res_arr {
                    let tpl_url = worker_read_url_from_step(step).unwrap_or_default();
                    let new_url = worker_replace_url_host(&tpl_url, &host)?;
                    if let Some(step_data) = worker_unwrap_container_mut(step) {
                        let keep_obj = step_data
                            .get("monitorDestination")
                            .is_some_and(Value::is_object);
                        if keep_obj {
                            step_data.insert(
                                "monitorDestination".to_string(),
                                json!({ "_type": "URL", "value": new_url }),
                            );
                        } else {
                            step_data
                                .insert("monitorDestination".to_string(), Value::String(new_url));
                        }
                    }
                }
            }
        } else {
            let dest = cur_arr
                .iter()
                .find_map(|s| {
                    worker_unwrap_container(s)
                        .and_then(|sd| sd.get("monitorDestination"))
                        .filter(|d| match d {
                            Value::String(st) => !st.trim().is_empty(),
                            Value::Object(o) => o
                                .get("value")
                                .and_then(Value::as_str)
                                .is_some_and(|st| !st.trim().is_empty()),
                            _ => false,
                        })
                        .cloned()
                })
                .ok_or_else(|| {
                    "This monitor was made for a network device but checks no address, so a sync cannot tell which address to keep. Set its destination to the device's address, then sync again.".to_string()
                })?;
            if let Some(res_arr) = worker_unwrap_container_mut(&mut result)
                .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
                .and_then(Value::as_array_mut)
            {
                for step in res_arr {
                    if let Some(step_data) = worker_unwrap_container_mut(step) {
                        step_data.insert("monitorDestination".to_string(), dest.clone());
                    }
                }
            }
        }
    }

    Ok(result)
}

/// Overlays non-blank template custom field defaults onto existing monitor custom fields.
pub fn worker_overlay_custom_fields(
    monitor_custom_fields: Option<&Value>,
    template_custom_fields: Option<&Value>,
) -> Option<Value> {
    let tpl_obj = template_custom_fields.and_then(Value::as_object)?;
    let mut defaults = Map::new();
    for (k, v) in tpl_obj {
        let is_blank = match v {
            Value::Null => true,
            Value::String(s) => s.trim().is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Bool(_) | Value::Number(_) | Value::Object(_) => false,
        };
        if !is_blank {
            defaults.insert(k.clone(), v.clone());
        }
    }
    if defaults.is_empty() {
        return None;
    }
    let mut merged = monitor_custom_fields
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (k, v) in defaults {
        merged.insert(k, v);
    }
    Some(Value::Object(merged))
}

pub(super) fn worker_has_monitor_criteria(steps: Option<&Value>) -> bool {
    steps
        .and_then(worker_unwrap_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|step| {
                worker_unwrap_container(step)
                    .and_then(|s| s.get("monitorCriteria"))
                    .and_then(worker_unwrap_container)
                    .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
                    .and_then(Value::as_array)
                    .is_some_and(|list| !list.is_empty())
            })
        })
}

/// Clears criteria instances on every step while keeping destinations and settings intact.
pub fn worker_clear_monitor_criteria(steps: &Value) -> Value {
    let mut cloned = steps.clone();
    if let Some(arr) = worker_unwrap_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for step in arr {
            if let Some(step_data) = worker_unwrap_container_mut(step) {
                if let Some(mc_val) = step_data.get_mut("monitorCriteria") {
                    if let Some(mc_data) = worker_unwrap_container_mut(mc_val) {
                        mc_data.insert(
                            "monitorCriteriaInstanceArray".to_string(),
                            Value::Array(Vec::new()),
                        );
                        continue;
                    }
                }
                step_data.insert(
                    "monitorCriteria".to_string(),
                    json!({
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [] }
                    }),
                );
            }
        }
    }
    cloned
}

#[derive(Debug, Clone, Copy)]
pub(super) enum WorkerCriteriaReplacedBecause {
    LinkedToTemplate,
    ClearedOnUnlink,
}

pub(super) fn worker_extract_removed_auto_resolve(
    before: Option<&Value>,
    after: Option<&Value>,
) -> (HashMap<String, Vec<String>>, HashMap<String, Vec<String>>) {
    let mut kept_ids: HashSet<String> = HashSet::new();
    let mut kept_incident_tpls: HashMap<String, HashSet<String>> = HashMap::new();
    let mut kept_has_alerts: HashSet<String> = HashSet::new();

    if let Some(steps) = after
        .and_then(worker_unwrap_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    {
        for step in steps {
            if let Some(list) = worker_unwrap_container(step)
                .and_then(|s| s.get("monitorCriteria"))
                .and_then(worker_unwrap_container)
                .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
                .and_then(Value::as_array)
            {
                for inst in list {
                    if let Some(d) = worker_unwrap_container(inst) {
                        if let Some(cid) = d.get("id").and_then(worker_read_id) {
                            kept_ids.insert(cid.to_string());
                            let set = kept_incident_tpls.entry(cid.to_string()).or_default();
                            if let Some(incs) = d.get("incidents").and_then(Value::as_array) {
                                for inc in incs {
                                    if let Some(tid) = inc.get("id").and_then(worker_read_id) {
                                        set.insert(tid.to_string());
                                    }
                                }
                            }
                            if d.get("alerts")
                                .and_then(Value::as_array)
                                .is_some_and(|a| !a.is_empty())
                            {
                                kept_has_alerts.insert(cid.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    let mut removed_incidents: HashMap<String, Vec<String>> = HashMap::new();
    let mut removed_alerts: HashMap<String, Vec<String>> = HashMap::new();

    if let Some(steps) = before
        .and_then(worker_unwrap_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    {
        for step in steps {
            if let Some(list) = worker_unwrap_container(step)
                .and_then(|s| s.get("monitorCriteria"))
                .and_then(worker_unwrap_container)
                .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
                .and_then(Value::as_array)
            {
                for inst in list {
                    let Some(d) = worker_unwrap_container(inst) else {
                        continue;
                    };
                    let Some(cid) = d.get("id").and_then(worker_read_id) else {
                        continue;
                    };
                    let is_kept = kept_ids.contains(cid);
                    if let Some(incs) = d.get("incidents").and_then(Value::as_array) {
                        for inc in incs {
                            if !inc
                                .get("autoResolveIncident")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                            {
                                continue;
                            }
                            let tid = inc
                                .get("id")
                                .and_then(worker_read_id)
                                .unwrap_or_default()
                                .to_string();
                            let gone = if !is_kept {
                                true
                            } else if tid.is_empty() {
                                kept_incident_tpls.get(cid).is_none_or(HashSet::is_empty)
                            } else {
                                kept_incident_tpls
                                    .get(cid)
                                    .is_none_or(|s| !s.contains(&tid))
                            };
                            if gone {
                                removed_incidents
                                    .entry(cid.to_string())
                                    .or_default()
                                    .push(tid);
                            }
                        }
                    }
                    if let Some(alerts) = d.get("alerts").and_then(Value::as_array) {
                        for alert in alerts {
                            if !alert
                                .get("autoResolveAlert")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                            {
                                continue;
                            }
                            if !is_kept || !kept_has_alerts.contains(cid) {
                                let tid = alert
                                    .get("id")
                                    .and_then(worker_read_id)
                                    .unwrap_or_default()
                                    .to_string();
                                removed_alerts.entry(cid.to_string()).or_default().push(tid);
                            }
                        }
                    }
                }
            }
        }
    }

    (removed_incidents, removed_alerts)
}

pub(super) struct RemovedCriteriaContext<'a> {
    pub(super) project_id: Uuid,
    pub(super) monitor_id: Uuid,
    pub(super) monitor_name: &'a str,
    pub(super) template_name: &'a str,
    pub(super) because: WorkerCriteriaReplacedBecause,
    pub(super) old_steps: Option<&'a Value>,
    pub(super) new_steps: Option<&'a Value>,
}

pub(super) async fn resolve_removed_criteria_in_worker(
    pool: &PgPool,
    ctx: &RemovedCriteriaContext<'_>,
) -> (u64, u64) {
    let RemovedCriteriaContext {
        project_id,
        monitor_id,
        monitor_name,
        template_name,
        because,
        old_steps,
        new_steps,
    } = *ctx;
    let (removed_incidents, removed_alerts) =
        worker_extract_removed_auto_resolve(old_steps, new_steps);
    if removed_incidents.is_empty() && removed_alerts.is_empty() {
        return (0, 0);
    }

    let mut resolved_inc = 0u64;
    let mut resolved_alrt = 0u64;

    if !removed_incidents.is_empty() {
        let open_rows = sqlx::query(
            r#"SELECT i."_id", i."createdCriteriaId", i."createdIncidentTemplateId"
               FROM "Incident" i
               INNER JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
               INNER JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
               WHERE im."monitorId" = $1
                 AND i."projectId" = $2
                 AND i."deletedAt" IS NULL
                 AND COALESCE(s."isResolvedState", FALSE) = FALSE"#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let matched: Vec<Uuid> = open_rows
            .iter()
            .filter_map(|row| {
                let id: Uuid = row.try_get("_id").ok()?;
                let cid: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
                let tid: Option<String> = row.try_get("createdIncidentTemplateId").ok().flatten();
                let list = cid.as_deref().and_then(|c| removed_incidents.get(c))?;
                let ok = match tid.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(t) => list
                        .iter()
                        .any(|x| !x.is_empty() && x.eq_ignore_ascii_case(t)),
                    None => !list.is_empty(),
                };
                ok.then_some(id)
            })
            .collect();

        if !matched.is_empty() {
            let resolved_state: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "IncidentState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" = TRUE
                   ORDER BY "order" ASC NULLS LAST, "createdAt" ASC LIMIT 1"#,
            )
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();

            if let Some(resolved_id) = resolved_state {
                let root_cause = match because {
                    WorkerCriteriaReplacedBecause::LinkedToTemplate => format!(
                        "The monitor **{monitor_name}** was linked to the template **{template_name}**, and its criteria replaced the ones that opened this incident. This incident was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there, the monitor's new criteria open a new incident."
                    ),
                    WorkerCriteriaReplacedBecause::ClearedOnUnlink => format!(
                        "The monitor **{monitor_name}** was unlinked from the template **{template_name}**, and the template's criteria were cleared from it. This incident was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now."
                    ),
                };
                for inc_id in matched {
                    let updated = sqlx::query(
                        r#"UPDATE "Incident"
                           SET "currentIncidentStateId" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
                             AND "currentIncidentStateId" IS DISTINCT FROM $2"#,
                    )
                    .bind(inc_id)
                    .bind(resolved_id)
                    .bind(project_id)
                    .execute(pool)
                    .await;
                    if updated.is_ok_and(|r| r.rows_affected() > 0) {
                        let _ = sqlx::query(
                            r#"UPDATE "IncidentStateTimeline"
                               SET "endsAt" = NOW(), "updatedAt" = NOW()
                               WHERE "incidentId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
                        )
                        .bind(inc_id)
                        .execute(pool)
                        .await;
                        let _ = sqlx::query(
                            r#"INSERT INTO "IncidentStateTimeline" (
                                   "_id", "projectId", "incidentId", "incidentStateId",
                                   "rootCause", "startsAt", "isOwnerNotified",
                                   "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
                                   "version", "createdByActorType", "createdAt", "updatedAt"
                               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, FALSE, 'Skipped', 1, 'System', NOW(), NOW())"#,
                        )
                        .bind(Uuid::new_v4())
                        .bind(project_id)
                        .bind(inc_id)
                        .bind(resolved_id)
                        .bind(&root_cause)
                        .execute(pool)
                        .await;
                        resolved_inc = resolved_inc.saturating_add(1);
                    }
                }
            }
        }
    }

    if !removed_alerts.is_empty() {
        let open_rows = sqlx::query(
            r#"SELECT a."_id", a."createdCriteriaId"
               FROM "Alert" a
               INNER JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
               WHERE a."monitorId" = $1
                 AND a."projectId" = $2
                 AND a."deletedAt" IS NULL
                 AND COALESCE(s."isResolvedState", FALSE) = FALSE"#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let matched: Vec<Uuid> = open_rows
            .iter()
            .filter_map(|row| {
                let id: Uuid = row.try_get("_id").ok()?;
                let cid: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
                cid.as_deref()
                    .and_then(|c| removed_alerts.get(c))
                    .is_some_and(|l| !l.is_empty())
                    .then_some(id)
            })
            .collect();

        if !matched.is_empty() {
            let resolved_state: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "AlertState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" = TRUE
                   ORDER BY "order" ASC NULLS LAST, "createdAt" ASC LIMIT 1"#,
            )
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();

            if let Some(resolved_id) = resolved_state {
                let root_cause = match because {
                    WorkerCriteriaReplacedBecause::LinkedToTemplate => format!(
                        "The monitor **{monitor_name}** was linked to the template **{template_name}**, and its criteria replaced the ones that opened this alert. This alert was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there, the monitor's new criteria open a new alert."
                    ),
                    WorkerCriteriaReplacedBecause::ClearedOnUnlink => format!(
                        "The monitor **{monitor_name}** was unlinked from the template **{template_name}**, and the template's criteria were cleared from it. This alert was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now."
                    ),
                };
                for alert_id in matched {
                    let updated = sqlx::query(
                        r#"UPDATE "Alert"
                           SET "currentAlertStateId" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
                             AND "currentAlertStateId" IS DISTINCT FROM $2"#,
                    )
                    .bind(alert_id)
                    .bind(resolved_id)
                    .bind(project_id)
                    .execute(pool)
                    .await;
                    if updated.is_ok_and(|r| r.rows_affected() > 0) {
                        let _ = sqlx::query(
                            r#"UPDATE "AlertStateTimeline"
                               SET "endsAt" = NOW(), "updatedAt" = NOW()
                               WHERE "alertId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
                        )
                        .bind(alert_id)
                        .execute(pool)
                        .await;
                        let _ = sqlx::query(
                            r#"INSERT INTO "AlertStateTimeline" (
                                   "_id", "projectId", "alertId", "alertStateId",
                                   "rootCause", "startsAt", "isOwnerNotified",
                                   "version", "createdByActorType", "createdAt", "updatedAt"
                               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, 1, 'System', NOW(), NOW())"#,
                        )
                        .bind(Uuid::new_v4())
                        .bind(project_id)
                        .bind(alert_id)
                        .bind(resolved_id)
                        .bind(&root_cause)
                        .execute(pool)
                        .await;
                        resolved_alrt = resolved_alrt.saturating_add(1);
                    }
                }
            }
        }
    }

    (resolved_inc, resolved_alrt)
}
