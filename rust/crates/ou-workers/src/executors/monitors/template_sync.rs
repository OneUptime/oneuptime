//! Monitor template step syncing and removed-criteria auto-resolution helpers.

use serde_json::{json, Map, Value};
use std::net::IpAddr;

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
