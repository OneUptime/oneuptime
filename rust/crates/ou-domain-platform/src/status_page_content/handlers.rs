use super::*;
use crate::file_response::attachment_response;
use crate::node_rows::{flag, id, ContentRead, Filter, NEWEST_FIRST};
use crate::state::PlatformDomainState;
use crate::status_page_uptime::{compute_uptime_history, UptimeHistoryQuery};
use crate::status_pages_forms::{attachment_not_found, is_uuid, resolve_readable_status_page};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::Method;
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// HTTP Handlers for Overview / Incidents / Episodes / Maintenances
// ============================================================================

/// Extracts a status color string from either a plain hex string or `{ "_type": "Color", "value": "#..." }`.
pub(super) fn extract_color_string(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    v.get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Extracts an entity ID from either a plain string or `{ "_type": "ObjectID", "value": "..." }`.
pub(super) fn extract_id_string(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    v.get("value")
        .or_else(|| v.get("_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Extracts an ISO timestamp string from either a plain string or `{ "_type": "DateTime", "value": "..." }`.
pub(super) fn extract_datetime_string(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    v.get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(super) fn summary_status_json(status: &Value) -> Option<Value> {
    let name = status
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let color = extract_color_string(status.get("color"));
    let is_operational = status
        .get("isOperationalState")
        .or_else(|| status.get("isOperational"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(json!({
        "name": name,
        "color": color,
        "isOperational": is_operational,
    }))
}

pub(super) fn build_group_paths(groups: &[Value]) -> HashMap<String, String> {
    let by_id: HashMap<String, (&str, Option<String>)> = groups
        .iter()
        .filter_map(|g| {
            let gid = extract_id_string(g.get("_id"))?;
            let name = g.get("name").and_then(Value::as_str).unwrap_or("").trim();
            let parent = extract_id_string(g.get("parentStatusPageGroupId"));
            Some((gid, (name, parent)))
        })
        .collect();
    let mut paths = HashMap::new();
    for gid in by_id.keys() {
        let mut parts: Vec<&str> = Vec::new();
        let mut cursor = Some(gid.as_str());
        let mut visited: HashSet<&str> = HashSet::new();
        while let Some(cur) = cursor {
            if !visited.insert(cur) {
                break;
            }
            if let Some((name, parent)) = by_id.get(cur) {
                if !name.is_empty() {
                    parts.push(*name);
                }
                cursor = parent.as_deref();
            } else {
                break;
            }
        }
        parts.reverse();
        if !parts.is_empty() {
            paths.insert(gid.clone(), parts.join(" / "));
        }
    }
    paths
}

pub(super) fn affected_resource_ids_for_monitors(
    monitor_ids: &HashSet<String>,
    shown_resources: &[&Value],
    monitors_in_group: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut out = Vec::new();
    for res in shown_resources {
        let Some(res_id) = extract_id_string(res.get("_id")) else {
            continue;
        };
        let matches_direct = extract_id_string(res.get("monitorId"))
            .or_else(|| {
                res.get("monitor")
                    .and_then(|m| extract_id_string(m.get("_id")))
            })
            .is_some_and(|mid| monitor_ids.contains(&mid));
        let matches_group = extract_id_string(res.get("monitorGroupId")).is_some_and(|gid| {
            monitors_in_group
                .get(&gid)
                .is_some_and(|mids| mids.iter().any(|mid| monitor_ids.contains(mid)))
        });
        if matches_direct || matches_group {
            out.push(res_id);
        }
    }
    out
}

/// Cuts down a full `shown_overview` payload into Node's documented `StatusPageSummary`
/// shape (`StatusPageSummaryBuilder.fromOverview` + `StatusPageSummaryUtil.toJSON`).
pub fn build_status_page_summary_from_overview(overview: &Value) -> Value {
    let monitor_statuses = overview
        .get("monitorStatuses")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let status_by_id: HashMap<String, &Value> = monitor_statuses
        .iter()
        .filter_map(|s| extract_id_string(s.get("_id")).map(|sid| (sid, s)))
        .collect();

    let not_monitored: HashSet<String> = overview
        .get("notMonitoredResourceIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| extract_id_string(Some(v)))
                .collect()
        })
        .unwrap_or_default();

    let group_current_statuses: HashMap<String, String> = overview
        .get("monitorGroupCurrentStatuses")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| extract_id_string(Some(v)).map(|sid| (k.clone(), sid)))
                .collect()
        })
        .unwrap_or_default();

    let monitors_in_group: HashMap<String, Vec<String>> = overview
        .get("monitorsInGroup")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .map(|(k, v)| {
                    let ids = v
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| extract_id_string(Some(e)))
                                .collect()
                        })
                        .unwrap_or_default();
                    (k.clone(), ids)
                })
                .collect()
        })
        .unwrap_or_default();

    let groups = overview
        .get("resourceGroups")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let group_paths = build_group_paths(groups);

    let all_resources = overview
        .get("statusPageResources")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let shown_resources: Vec<&Value> = all_resources
        .iter()
        .filter(|r| {
            extract_id_string(r.get("_id")).is_some()
                && (extract_id_string(r.get("monitorId")).is_some()
                    || r.get("monitor").is_some_and(|m| !m.is_null())
                    || extract_id_string(r.get("monitorGroupId")).is_some())
        })
        .collect();

    let maint_states_by_id: HashMap<String, &Value> = overview
        .get("scheduledMaintenanceStates")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| extract_id_string(s.get("_id")).map(|sid| (sid, s)))
                .collect()
        })
        .unwrap_or_default();

    let mut ongoing_maint = Vec::new();
    let mut upcoming_maint = Vec::new();
    let mut under_maintenance_resource_ids: HashSet<String> = HashSet::new();

    for ev in overview
        .get("scheduledMaintenanceEvents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(ev_id) = extract_id_string(ev.get("_id")) else {
            continue;
        };
        let state_id =
            extract_id_string(ev.get("currentScheduledMaintenanceStateId")).or_else(|| {
                ev.get("currentScheduledMaintenanceState")
                    .and_then(|s| extract_id_string(s.get("_id")))
            });
        let state_row = state_id
            .as_deref()
            .and_then(|sid| maint_states_by_id.get(sid))
            .copied();
        let is_resolved = state_row
            .and_then(|s| s.get("isResolvedState").and_then(Value::as_bool))
            .unwrap_or(false)
            || state_row
                .and_then(|s| s.get("isEndedState").and_then(Value::as_bool))
                .unwrap_or(false);
        if is_resolved {
            continue;
        }
        let is_ongoing = state_row
            .and_then(|s| s.get("isOngoingState").and_then(Value::as_bool))
            .unwrap_or(false);
        let state_name = state_row
            .and_then(|s| s.get("name").and_then(Value::as_str))
            .or_else(|| {
                ev.get("currentScheduledMaintenanceState")
                    .and_then(|s| s.get("name").and_then(Value::as_str))
            })
            .map(ToString::to_string);
        let ev_monitors: HashSet<String> = ev
            .get("monitors")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        extract_id_string(m.get("_id")).or_else(|| extract_id_string(Some(m)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let affected =
            affected_resource_ids_for_monitors(&ev_monitors, &shown_resources, &monitors_in_group);
        if is_ongoing {
            for rid in &affected {
                under_maintenance_resource_ids.insert(rid.clone());
            }
        }
        let entry = json!({
            "id": ev_id,
            "title": ev.get("title").and_then(Value::as_str).unwrap_or(""),
            "startsAt": extract_datetime_string(ev.get("startsAt")),
            "endsAt": extract_datetime_string(ev.get("endsAt")),
            "state": state_name,
            "affectedResourceIds": affected,
        });
        if is_ongoing {
            ongoing_maint.push(entry);
        } else {
            upcoming_maint.push(entry);
        }
    }

    let summary_resources: Vec<Value> = shown_resources
        .iter()
        .filter_map(|res| {
            let rid = extract_id_string(res.get("_id"))?;
            let name = res
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    res.get("monitor")
                        .and_then(|m| m.get("name").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("")
                .to_string();
            let group_name = extract_id_string(res.get("statusPageGroupId"))
                .and_then(|gid| group_paths.get(&gid).cloned());
            let is_monitored = !not_monitored.contains(&rid);
            let show_current_status = res
                .get("showCurrentStatus")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let current_status = if !is_monitored || !show_current_status {
                Value::Null
            } else {
                let status_id = res
                    .get("monitor")
                    .and_then(|m| extract_id_string(m.get("currentMonitorStatusId")))
                    .or_else(|| {
                        extract_id_string(res.get("monitorGroupId"))
                            .and_then(|gid| group_current_statuses.get(&gid).cloned())
                    });
                status_id
                    .as_deref()
                    .and_then(|sid| status_by_id.get(sid))
                    .and_then(|s| summary_status_json(s))
                    .unwrap_or_else(|| {
                        json!({
                            "name": "Operational",
                            "color": "#2ab57d",
                            "isOperational": true,
                        })
                    })
            };
            Some(json!({
                "id": rid,
                "name": name,
                "groupName": group_name,
                "currentStatus": current_status,
                "isMonitored": is_monitored,
                "isUnderMaintenance": under_maintenance_resource_ids.contains(&rid),
            }))
        })
        .collect();

    let incident_list_mode = overview
        .get("incidentListMode")
        .and_then(Value::as_str)
        .unwrap_or("incidents");
    let source_list = if incident_list_mode == "episodes" {
        overview.get("activeEpisodes").and_then(Value::as_array)
    } else {
        overview.get("activeIncidents").and_then(Value::as_array)
    };
    let active_incidents: Vec<Value> = source_list
        .into_iter()
        .flatten()
        .filter_map(|inc| {
            let iid = extract_id_string(inc.get("_id"))?;
            let state_obj = inc.get("currentIncidentState");
            if state_obj
                .and_then(|s| s.get("isResolvedState").and_then(Value::as_bool))
                .unwrap_or(false)
            {
                return None;
            }
            let state_name = state_obj
                .and_then(|s| s.get("name").and_then(Value::as_str))
                .map(ToString::to_string);
            let severity_name = inc
                .get("incidentSeverity")
                .and_then(|s| s.get("name").and_then(Value::as_str))
                .map(ToString::to_string);
            let inc_monitors: HashSet<String> = inc
                .get("monitors")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| {
                            extract_id_string(m.get("_id")).or_else(|| extract_id_string(Some(m)))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let affected = affected_resource_ids_for_monitors(
                &inc_monitors,
                &shown_resources,
                &monitors_in_group,
            );
            Some(json!({
                "id": iid,
                "title": inc.get("title").and_then(Value::as_str).unwrap_or(""),
                "declaredAt": extract_datetime_string(inc.get("declaredAt"))
                    .or_else(|| extract_datetime_string(inc.get("createdAt"))),
                "state": state_name,
                "severity": severity_name,
                "affectedResourceIds": affected,
            }))
        })
        .collect();

    let overall_status = overview
        .get("overallStatus")
        .filter(|v| !v.is_null())
        .and_then(summary_status_json)
        .unwrap_or(Value::Null);

    json!({
        "overallStatus": overall_status,
        "resources": summary_resources,
        "activeIncidents": active_incidents,
        "ongoingScheduledMaintenance": ongoing_maint,
        "upcomingScheduledMaintenance": upcoming_maint,
    })
}

/// `GET|POST /status-page/summary/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn summary(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let overview_payload = shown_overview(state, page.id, None).await?;
    let summary_payload = build_status_page_summary_from_overview(&overview_payload);
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &summary_payload,
    ))
}

/// Computes `(status_name, status_color)` for the status page SVG badge from the
/// PostgreSQL content engine, applying all group status aggregation rules and
/// `Not monitored` / `Not monitored yet` fallbacks.
pub(crate) async fn badge_status(
    state: &PlatformDomainState,
    page_id: Uuid,
) -> Result<(String, String), PlatformError> {
    let overview_payload = shown_overview(state, page_id, None).await?;
    let resources = overview_payload
        .get("statusPageResources")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let not_monitored = overview_payload
        .get("notMonitoredResourceIds")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let not_monitored_yet = overview_payload
        .get("notMonitoredYetResourceIds")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if !resources.is_empty() && not_monitored >= resources.len() {
        let label = if not_monitored_yet >= resources.len() {
            "Not monitored yet"
        } else {
            "Not monitored"
        };
        return Ok((label.to_string(), "#6b7280".to_string()));
    }
    if let Some(overall) = overview_payload
        .get("overallStatus")
        .filter(|v| !v.is_null())
    {
        let name = overall
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Unknown")
            .to_string();
        let color =
            extract_color_string(overall.get("color")).unwrap_or_else(|| "#808080".to_string());
        return Ok((name, color));
    }
    Ok(("Unknown".to_string(), "#808080".to_string()))
}

pub(super) fn round_uptime_precision(pct: f64, precision: Option<&str>) -> f64 {
    let clamped = pct.clamp(0.0, 100.0);
    let factor = match precision.map(str::trim) {
        Some("99%" | "0" | "NO_DECIMAL") => 1.0,
        Some("99.99%" | "2" | "TWO_DECIMAL") => 100.0,
        Some("99.999%" | "3" | "THREE_DECIMAL") => 1000.0,
        _ => 10.0,
    };
    (clamped * factor).round() / factor
}

async fn measure_window_uptime_percentages(
    state: &PlatformDomainState,
    overview_payload: &Value,
    monitor_statuses: &[Value],
    all_resources: &[Value],
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
) -> Result<(HashMap<String, f64>, HashMap<String, f64>), PlatformError> {
    let mut ranked_status_ids: Vec<Uuid> = Vec::new();
    for s in monitor_statuses {
        if let Some(uid) = extract_id_string(s.get("_id")).and_then(|id| Uuid::parse_str(&id).ok())
        {
            ranked_status_ids.push(uid);
        }
    }
    let mut downtime_status_ids: HashSet<Uuid> = overview_payload
        .get("statusPage")
        .and_then(|sp| sp.get("downtimeMonitorStatuses"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    extract_id_string(s.get("_id")).or_else(|| extract_id_string(Some(s)))
                })
                .filter_map(|id| Uuid::parse_str(&id).ok())
                .collect()
        })
        .unwrap_or_default();
    if downtime_status_ids.is_empty() {
        for s in monitor_statuses {
            if s.get("isOperationalState").and_then(Value::as_bool) != Some(true) {
                if let Some(uid) =
                    extract_id_string(s.get("_id")).and_then(|id| Uuid::parse_str(&id).ok())
                {
                    downtime_status_ids.insert(uid);
                }
            }
        }
    }

    let monitors_in_group_raw: HashMap<Uuid, Vec<Uuid>> = overview_payload
        .get("monitorsInGroup")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| {
                    let gid = Uuid::parse_str(k).ok()?;
                    let mids = v
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| extract_id_string(Some(e)))
                                .filter_map(|s| Uuid::parse_str(&s).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    Some((gid, mids))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut monitors_to_measure: Vec<Uuid> = Vec::new();
    let mut seen_monitors = HashSet::new();
    let mut groups_to_measure: Vec<(Uuid, Vec<Uuid>)> = Vec::new();
    let mut merged_group_ids: HashSet<Uuid> = HashSet::new();

    for res in all_resources {
        if let Some(mid) = extract_id_string(res.get("monitorId"))
            .or_else(|| {
                res.get("monitor")
                    .and_then(|m| extract_id_string(m.get("_id")))
            })
            .and_then(|s| Uuid::parse_str(&s).ok())
        {
            if seen_monitors.insert(mid) {
                monitors_to_measure.push(mid);
            }
        }
        if let Some(gid) =
            extract_id_string(res.get("monitorGroupId")).and_then(|s| Uuid::parse_str(&s).ok())
        {
            let members = monitors_in_group_raw.get(&gid).cloned().unwrap_or_default();
            for mid in &members {
                if seen_monitors.insert(*mid) {
                    monitors_to_measure.push(*mid);
                }
            }
            if merged_group_ids.insert(gid) {
                groups_to_measure.push((gid, members));
            }
        }
    }

    let mut monitor_uptime_pct: HashMap<String, f64> = HashMap::new();
    let mut group_uptime_pct: HashMap<String, f64> = HashMap::new();

    if let Some(pool) = state.store.pg_pool() {
        let hist = compute_uptime_history(
            pool,
            &UptimeHistoryQuery {
                monitor_ids: &monitors_to_measure,
                monitor_groups: &groups_to_measure,
                merged_downtime_group_ids: &merged_group_ids,
                ranked_status_ids: &ranked_status_ids,
                downtime_status_ids: &downtime_status_ids,
                start: start_date,
                end: end_date,
                requested_timezone: None,
            },
        )
        .await?;

        if let Some(monitors) = hist
            .uptime_daily_aggregate
            .get("monitors")
            .and_then(Value::as_array)
        {
            for m in monitors {
                let Some(mid) = m.get("monitorId").and_then(Value::as_str) else {
                    continue;
                };
                let (mut total_s, mut down_s) = (0.0f64, 0.0f64);
                for day in m
                    .get("days")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    total_s += day
                        .get("totalSeconds")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    down_s += day
                        .get("downtimeSeconds")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                }
                let pct = if total_s > 0.0 {
                    ((total_s - down_s) / total_s) * 100.0
                } else {
                    100.0
                };
                monitor_uptime_pct.insert(mid.to_string(), pct.clamp(0.0, 100.0));
            }
        }
        if let Some(merged) = hist.monitor_group_merged_downtime.as_object() {
            for (gid, totals) in merged {
                let total_s = totals
                    .get("totalSeconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let down_s = totals
                    .get("downtimeSeconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let pct = if total_s > 0.0 {
                    ((total_s - down_s) / total_s) * 100.0
                } else {
                    100.0
                };
                group_uptime_pct.insert(gid.clone(), pct.clamp(0.0, 100.0));
            }
        }
    }

    Ok((monitor_uptime_pct, group_uptime_pct))
}

fn build_resource_uptime_entry(
    res: &Value,
    not_monitored: &HashSet<String>,
    group_current_statuses: &HashMap<String, String>,
    status_by_id: &HashMap<String, &Value>,
    monitor_uptime_pct: &HashMap<String, f64>,
    group_uptime_pct: &HashMap<String, f64>,
) -> Option<Value> {
    let rid = extract_id_string(res.get("_id"))?;
    let mon_id = extract_id_string(res.get("monitorId")).or_else(|| {
        res.get("monitor")
            .and_then(|m| extract_id_string(m.get("_id")))
    });
    let mg_id = extract_id_string(res.get("monitorGroupId"));
    if mon_id.is_none() && mg_id.is_none() {
        return None;
    }
    let name = res
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            res.get("monitor")
                .and_then(|m| m.get("name").and_then(Value::as_str))
        })
        .unwrap_or("")
        .to_string();
    let is_monitored = !not_monitored.contains(&rid);
    let show_current_status = res
        .get("showCurrentStatus")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let current_status = if !is_monitored || !show_current_status {
        Value::Null
    } else {
        let status_id = res
            .get("monitor")
            .and_then(|m| extract_id_string(m.get("currentMonitorStatusId")))
            .or_else(|| {
                mg_id
                    .as_deref()
                    .and_then(|g| group_current_statuses.get(g).cloned())
            });
        status_id
            .as_deref()
            .and_then(|sid| status_by_id.get(sid))
            .cloned()
            .cloned()
            .unwrap_or_else(|| {
                json!({
                    "name": "Operational",
                    "color": { "_type": "Color", "value": "#2ab57d" },
                    "isOperationalState": true,
                })
            })
    };
    let show_uptime = res
        .get("showUptimePercent")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let precision = res.get("uptimePercentPrecision").and_then(Value::as_str);
    let uptime_percent = if show_uptime && is_monitored {
        let raw_pct = mon_id
            .as_deref()
            .and_then(|mid| monitor_uptime_pct.get(mid).copied())
            .or_else(|| {
                mg_id
                    .as_deref()
                    .and_then(|gid| group_uptime_pct.get(gid).copied())
            })
            .unwrap_or(100.0);
        json!(round_uptime_precision(raw_pct, precision))
    } else {
        Value::Null
    };
    Some(json!({
        "statusPageResourceId": rid,
        "statusPageResourceName": name,
        "uptimePercent": uptime_percent,
        "currentStatus": current_status,
        "isMonitored": is_monitored,
    }))
}

/// `POST /status-page/uptime/:statusPageId` (PostgreSQL full per-resource and
/// per-group uptime payload over `[start_date, end_date]`).
pub(crate) async fn uptime(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    status_page_id: &str,
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
) -> Result<Value, PlatformError> {
    let page = readable_page(state, headers, status_page_id).await?;
    let overview_payload = shown_overview(state, page.id, None).await?;

    let monitor_statuses = overview_payload
        .get("monitorStatuses")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let status_by_id: HashMap<String, &Value> = monitor_statuses
        .iter()
        .filter_map(|s| extract_id_string(s.get("_id")).map(|sid| (sid, s)))
        .collect();
    let not_monitored: HashSet<String> = overview_payload
        .get("notMonitoredResourceIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| extract_id_string(Some(v)))
                .collect()
        })
        .unwrap_or_default();
    let group_current_statuses: HashMap<String, String> = overview_payload
        .get("monitorGroupCurrentStatuses")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| extract_id_string(Some(v)).map(|sid| (k.clone(), sid)))
                .collect()
        })
        .unwrap_or_default();

    let all_resources = overview_payload
        .get("statusPageResources")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let resource_groups = overview_payload
        .get("resourceGroups")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let (monitor_uptime_pct, group_uptime_pct) = measure_window_uptime_percentages(
        state,
        &overview_payload,
        monitor_statuses,
        all_resources,
        start_date,
        end_date,
    )
    .await?;

    let build_resource_uptime = |res: &Value| {
        build_resource_uptime_entry(
            res,
            &not_monitored,
            &group_current_statuses,
            &status_by_id,
            &monitor_uptime_pct,
            &group_uptime_pct,
        )
    };

    let ungrouped: Vec<Value> = all_resources
        .iter()
        .filter(|r| extract_id_string(r.get("statusPageGroupId")).is_none())
        .filter_map(build_resource_uptime)
        .collect();

    let mut group_uptimes = Vec::new();
    for g in resource_groups {
        let Some(gid) = extract_id_string(g.get("_id")) else {
            continue;
        };
        let g_resources: Vec<Value> = all_resources
            .iter()
            .filter(|r| {
                extract_id_string(r.get("statusPageGroupId")).as_deref() == Some(gid.as_str())
            })
            .filter_map(build_resource_uptime)
            .collect();
        let pcts: Vec<f64> = g_resources
            .iter()
            .filter_map(|r| r.get("uptimePercent").and_then(Value::as_f64))
            .collect();
        let show_uptime = g
            .get("showUptimePercent")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let precision = g.get("uptimePercentPrecision").and_then(Value::as_str);
        let g_uptime_pct = if show_uptime && !pcts.is_empty() {
            let avg = pcts.iter().sum::<f64>() / (pcts.len() as f64);
            json!(round_uptime_precision(avg, precision))
        } else {
            Value::Null
        };
        let is_monitored = g_resources.is_empty()
            || g_resources
                .iter()
                .any(|r| r.get("isMonitored").and_then(Value::as_bool) == Some(true));
        group_uptimes.push(json!({
            "statusPageGroupId": gid,
            "parentStatusPageGroupId": extract_id_string(g.get("parentStatusPageGroupId")),
            "statusPageGroupName": g.get("name").and_then(Value::as_str),
            "uptimePercent": g_uptime_pct,
            "statusPageResourceUptimes": g_resources,
            "currentStatus": Value::Null,
            "isMonitored": is_monitored,
        }));
    }

    Ok(json!({
        "statusPageResourceUptimes": ungrouped,
        "groupUptimes": group_uptimes,
        "startDate": start_date.to_rfc3339(),
        "endDate": end_date.to_rfc3339(),
    }))
}

/// `GET|POST /status-page/overview/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn overview(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
    query: &OverviewQuery,
    body: &Bytes,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let tz = extract_overview_timezone(query, body);
    let payload = shown_overview(state, page.id, tz.as_deref()).await?;
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &payload,
    ))
}

/// `GET|POST /status-page/incidents/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn incidents(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
    incident_id: Option<&str>,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let payload = shown_incidents(state, page.id, incident_id).await?;
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &payload,
    ))
}

/// `GET|POST /status-page/episodes/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn episodes(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
    episode_id: Option<&str>,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let payload = shown_episodes(state, page.id, episode_id).await?;
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &payload,
    ))
}

/// `GET|POST /status-page/scheduled-maintenance-events/:statusPageIdOrDomain` (PostgreSQL full payload).
pub(crate) async fn maintenances(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    id_or_domain: &str,
    maintenance_id: Option<&str>,
) -> Result<Response, PlatformError> {
    let page = readable_page(state, headers, id_or_domain).await?;
    let payload = shown_scheduled_maintenance_events(state, page.id, maintenance_id).await?;
    Ok(status_page_json(
        method,
        headers,
        page.is_open_to_everyone,
        &payload,
    ))
}

// ============================================================================
// Incident Attachment Routes (3 routes replacing INCIDENT_ATTACHMENTS_NOT_SERVED)
// ============================================================================

pub(super) async fn page_monitor_ids_for_attachment(
    state: &PlatformDomainState,
    page_id: Uuid,
) -> Result<Vec<Uuid>, PlatformError> {
    let resources = without_archived_monitors(
        state
            .store
            .read_content(&ContentRead::of(
                &LISTED_RESOURCE,
                vec![Filter::Is("statusPageId", page_id)],
                NEWEST_FIRST,
            ))
            .await?,
    );
    let groups = group_members(state, &monitor_group_ids(&resources)).await?;
    Ok(monitors_on_page(&resources, &groups))
}

pub(super) async fn load_project_owned_attached_file(
    state: &PlatformDomainState,
    attachments: Option<&Value>,
    file_id: &str,
    project_id: &str,
) -> Result<Option<crate::state::StoredFile>, PlatformError> {
    let target_lower = file_id.to_ascii_lowercase();
    let is_attached = attachments.and_then(Value::as_array).is_some_and(|arr| {
        arr.iter()
            .filter_map(|item| item.get("_id").and_then(Value::as_str))
            .any(|aid| aid.eq_ignore_ascii_case(&target_lower))
    });
    if !is_attached {
        return Ok(None);
    }
    Ok(state.store.get_file(&target_lower).await?.filter(|file| {
        file.project_id
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case(project_id))
    }))
}

/// `GET /status-page/incident-public-note/attachment/{statusPageId}/{incidentId}/{noteId}/{fileId}`.
pub(crate) async fn incident_public_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, incident_id, note_id, file_id)): Path<(String, String, String, String)>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &incident_id, &note_id, &file_id]
        .iter()
        .all(|raw| is_uuid(raw))
    {
        return Err(attachment_not_found());
    }
    let page_record = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if state.store.pg_pool().is_none() {
        return Err(attachment_not_found());
    }
    let (Ok(page_uuid), Ok(inc_uuid), Ok(note_uuid)) = (
        Uuid::parse_str(&page_record.id),
        Uuid::parse_str(&incident_id),
        Uuid::parse_str(&note_id),
    ) else {
        return Err(attachment_not_found());
    };

    let page_row = page_row(&state, page_uuid, &PAGE_ATTACHMENT_SETTINGS)
        .await
        .map_err(|_| attachment_not_found())?;
    let Some(project_uuid) = id(&page_row, "projectId") else {
        return Err(attachment_not_found());
    };
    if !flag(&page_row, "showIncidentsOnStatusPage") {
        return Err(attachment_not_found());
    }
    let page_monitors = page_monitor_ids_for_attachment(&state, page_uuid).await?;
    if page_monitors.is_empty() {
        return Err(attachment_not_found());
    }
    let only_show_scoped = flag(&page_row, "onlyShowScopedIncidents");
    // Incident must be visible on status page, not private, on page monitors, and in scope.
    let mut inc_read = ContentRead::of(
        &ID_ONLY_INCIDENT,
        vec![
            Filter::Is("_id", inc_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::IsNotTrue("isPrivate"),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::IncidentScope {
                status_page_id: page_uuid,
                only_show_scoped,
            },
            Filter::Pairs {
                join_table: "IncidentMonitor",
                owner: "incidentId",
                other: "monitorId",
                ids: page_monitors,
            },
        ],
        NEWEST_FIRST,
    );
    inc_read.limit = Some(1);
    if state.store.read_content(&inc_read).await?.is_empty() {
        return Err(attachment_not_found());
    }

    // Public note must be published and belong to this incident + project.
    let mut note_read = ContentRead::of(
        &INCIDENT_PUBLIC_NOTE,
        vec![
            Filter::Is("_id", note_uuid),
            Filter::Is("incidentId", inc_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::Flag("isPublished", true),
        ],
        NEWEST_FIRST,
    );
    note_read.limit = Some(1);
    let Some(note_row) = state
        .store
        .read_content(&note_read)
        .await?
        .into_iter()
        .next()
    else {
        return Err(attachment_not_found());
    };

    let file = load_project_owned_attached_file(
        &state,
        note_row.get("attachments"),
        &file_id,
        &project_uuid.to_string(),
    )
    .await?
    .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

/// `GET /status-page/incident-episode-public-note/attachment/{statusPageId}/{episodeId}/{noteId}/{fileId}`.
pub(crate) async fn incident_episode_public_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, episode_id, note_id, file_id)): Path<(String, String, String, String)>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &episode_id, &note_id, &file_id]
        .iter()
        .all(|raw| is_uuid(raw))
    {
        return Err(attachment_not_found());
    }
    let page_record = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if state.store.pg_pool().is_none() {
        return Err(attachment_not_found());
    }
    let (Ok(page_uuid), Ok(ep_uuid), Ok(note_uuid)) = (
        Uuid::parse_str(&page_record.id),
        Uuid::parse_str(&episode_id),
        Uuid::parse_str(&note_id),
    ) else {
        return Err(attachment_not_found());
    };

    let page_row = page_row(&state, page_uuid, &PAGE_ATTACHMENT_SETTINGS)
        .await
        .map_err(|_| attachment_not_found())?;
    let Some(project_uuid) = id(&page_row, "projectId") else {
        return Err(attachment_not_found());
    };
    if !flag(&page_row, "showEpisodesOnStatusPage") {
        return Err(attachment_not_found());
    }
    let page_monitors = page_monitor_ids_for_attachment(&state, page_uuid).await?;
    if page_monitors.is_empty() {
        return Err(attachment_not_found());
    }
    let only_show_scoped = flag(&page_row, "onlyShowScopedIncidents");

    // Episode must have at least one shown, non-private, in-scope member incident on page monitors.
    let members = state
        .store
        .read_content(&ContentRead::of(
            &EPISODE_MEMBER_SELECT,
            vec![
                Filter::Is("incidentEpisodeId", ep_uuid),
                Filter::Is("projectId", project_uuid),
            ],
            NEWEST_FIRST,
        ))
        .await?;
    let member_inc_ids: Vec<Uuid> = members.iter().filter_map(|m| id(m, "incidentId")).collect();
    if member_inc_ids.is_empty() {
        return Err(attachment_not_found());
    }
    let mut inc_read = ContentRead::of(
        &ID_ONLY_INCIDENT,
        vec![
            Filter::IsAnyOf("_id", member_inc_ids),
            Filter::Is("projectId", project_uuid),
            Filter::IsNotTrue("isPrivate"),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::IncidentScope {
                status_page_id: page_uuid,
                only_show_scoped,
            },
            Filter::Pairs {
                join_table: "IncidentMonitor",
                owner: "incidentId",
                other: "monitorId",
                ids: page_monitors,
            },
        ],
        NEWEST_FIRST,
    );
    inc_read.limit = Some(1);
    if state.store.read_content(&inc_read).await?.is_empty() {
        return Err(attachment_not_found());
    }

    // Episode itself must be visible on status page and not private.
    let mut ep_read = ContentRead::of(
        &ID_ONLY_EPISODE,
        vec![
            Filter::Is("_id", ep_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::IsNotTrue("isPrivate"),
        ],
        NEWEST_FIRST,
    );
    ep_read.limit = Some(1);
    if state.store.read_content(&ep_read).await?.is_empty() {
        return Err(attachment_not_found());
    }

    // Public note must be published and belong to this episode + project.
    let mut note_read = ContentRead::of(
        &EPISODE_PUBLIC_NOTE,
        vec![
            Filter::Is("_id", note_uuid),
            Filter::Is("incidentEpisodeId", ep_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::Flag("isPublished", true),
        ],
        NEWEST_FIRST,
    );
    note_read.limit = Some(1);
    let Some(note_row) = state
        .store
        .read_content(&note_read)
        .await?
        .into_iter()
        .next()
    else {
        return Err(attachment_not_found());
    };

    let file = load_project_owned_attached_file(
        &state,
        note_row.get("attachments"),
        &file_id,
        &project_uuid.to_string(),
    )
    .await?
    .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

/// `GET /status-page/incident/postmortem/attachment/{statusPageId}/{incidentId}/{fileId}`.
pub(crate) async fn incident_postmortem_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, incident_id, file_id)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &incident_id, &file_id]
        .iter()
        .all(|raw| is_uuid(raw))
    {
        return Err(attachment_not_found());
    }
    let page_record = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if state.store.pg_pool().is_none() {
        return Err(attachment_not_found());
    }
    let (Ok(page_uuid), Ok(inc_uuid)) = (
        Uuid::parse_str(&page_record.id),
        Uuid::parse_str(&incident_id),
    ) else {
        return Err(attachment_not_found());
    };

    let page_row = page_row(&state, page_uuid, &PAGE_ATTACHMENT_SETTINGS)
        .await
        .map_err(|_| attachment_not_found())?;
    let Some(project_uuid) = id(&page_row, "projectId") else {
        return Err(attachment_not_found());
    };
    if !flag(&page_row, "showIncidentsOnStatusPage") {
        return Err(attachment_not_found());
    }
    let page_monitors = page_monitor_ids_for_attachment(&state, page_uuid).await?;
    if page_monitors.is_empty() {
        return Err(attachment_not_found());
    }
    let only_show_scoped = flag(&page_row, "onlyShowScopedIncidents");

    // Incident must be visible, not private, on page monitors, in scope, AND showPostmortemOnStatusPage = true.
    let mut inc_read = ContentRead::of(
        &SHOWN_INCIDENT,
        vec![
            Filter::Is("_id", inc_uuid),
            Filter::Is("projectId", project_uuid),
            Filter::IsNotTrue("isPrivate"),
            Filter::Flag("isVisibleOnStatusPage", true),
            Filter::Flag("showPostmortemOnStatusPage", true),
            Filter::IncidentScope {
                status_page_id: page_uuid,
                only_show_scoped,
            },
            Filter::Pairs {
                join_table: "IncidentMonitor",
                owner: "incidentId",
                other: "monitorId",
                ids: page_monitors,
            },
        ],
        NEWEST_FIRST,
    );
    inc_read.limit = Some(1);
    let Some(inc_row) = state
        .store
        .read_content(&inc_read)
        .await?
        .into_iter()
        .next()
    else {
        return Err(attachment_not_found());
    };

    let file = load_project_owned_attached_file(
        &state,
        inc_row.get("postmortemAttachments"),
        &file_id,
        &project_uuid.to_string(),
    )
    .await?
    .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg_store::PgPlatformStore;
    use crate::state::{PlatformConfig, PlatformDomainState};
    use crate::RequestHeaders;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, Method, StatusCode};
    use serde_json::json;
    use std::sync::Arc;
    use uuid::Uuid;

    #[test]
    fn group_paths_affected_resources_and_resource_uptime_entry_work() {
        let g1 = Uuid::new_v4().to_string();
        let g2 = Uuid::new_v4().to_string();
        let g_cyc1 = Uuid::new_v4().to_string();
        let g_cyc2 = Uuid::new_v4().to_string();
        let paths = build_group_paths(&[
            json!({ "_id": g1, "name": "Core" }),
            json!({ "_id": g2, "name": "API", "parentStatusPageGroupId": g1 }),
            json!({ "_id": g_cyc1, "name": "LoopA", "parentStatusPageGroupId": g_cyc2 }),
            json!({ "_id": g_cyc2, "name": "LoopB", "parentStatusPageGroupId": g_cyc1 }),
        ]);
        assert_eq!(paths.get(&g1).map(String::as_str), Some("Core"));
        assert_eq!(paths.get(&g2).map(String::as_str), Some("Core / API"));
        assert!(paths.contains_key(&g_cyc1));

        let m1 = Uuid::new_v4().to_string();
        let m2 = Uuid::new_v4().to_string();
        let mg1 = Uuid::new_v4().to_string();
        let r1 = json!({ "_id": "res-1", "monitorId": m1, "displayName": "Web" });
        let r2 = json!({ "_id": "res-2", "monitorGroupId": mg1, "displayName": "Backend Group" });
        let r3 = json!({ "_id": "res-3" }); // no monitor/group -> ignored
        let mut mig = HashMap::new();
        mig.insert(mg1.clone(), vec![m2.clone()]);
        let affected = affected_resource_ids_for_monitors(
            &HashSet::from([m1.clone(), m2.clone()]),
            &[&r1, &r2, &r3],
            &mig,
        );
        assert_eq!(affected, vec!["res-1", "res-2"]);

        // build_resource_uptime_entry
        let st_id = Uuid::new_v4().to_string();
        let st_val = json!({ "_id": st_id, "name": "Operational", "color": "#00ff00", "isOperationalState": true });
        let mut status_by_id = HashMap::new();
        status_by_id.insert(st_id.clone(), &st_val);
        let mut mon_pct = HashMap::new();
        mon_pct.insert(m1.clone(), 99.95);
        let mut grp_pct = HashMap::new();
        grp_pct.insert(mg1.clone(), 98.5);
        let mut grp_status = HashMap::new();
        grp_status.insert(mg1.clone(), st_id.clone());

        let r1_full = json!({
            "_id": "res-1",
            "monitorId": m1,
            "displayName": "Web",
            "showUptimePercent": true,
            "uptimePercentPrecision": "99.99%",
            "monitor": { "_id": m1, "currentMonitorStatusId": st_id }
        });
        let e1 = build_resource_uptime_entry(
            &r1_full,
            &HashSet::new(),
            &grp_status,
            &status_by_id,
            &mon_pct,
            &grp_pct,
        );
        assert!(e1.is_some());
        if let Some(val) = e1 {
            assert_eq!(val["uptimePercent"], json!(99.95));
        }

        let e2 = build_resource_uptime_entry(
            &r2,
            &HashSet::new(),
            &grp_status,
            &status_by_id,
            &mon_pct,
            &grp_pct,
        );
        assert!(e2.is_some());
        assert!(build_resource_uptime_entry(
            &r3,
            &HashSet::new(),
            &grp_status,
            &status_by_id,
            &mon_pct,
            &grp_pct,
        )
        .is_none());
    }

    #[tokio::test]
    async fn status_page_overview_and_uptime_summary_work_against_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let page_id = Uuid::new_v4();
        let group_id = Uuid::new_v4();
        let status_op_id = Uuid::new_v4();
        let status_off_id = Uuid::new_v4();
        let monitor_id = Uuid::new_v4();
        let monitor_group_id = Uuid::new_v4();
        let resource_id = Uuid::new_v4();
        let mg_resource_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'SP Content Test', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("sp-content-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "createdAt", "updatedAt")
               VALUES
                 ($1, 1, $2, 'Operational', $3, '#00ff00', 1, true, false, NOW(), NOW()),
                 ($4, 1, $2, 'Offline', $5, '#ff0000', 5, false, true, NOW(), NOW())"#,
        )
        .bind(status_op_id)
        .bind(project_id)
        .bind(format!("op-{}", status_op_id.simple()))
        .bind(status_off_id)
        .bind(format!("off-{}", status_off_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Public API', $3, 'Website', $4, NOW(), NOW())"#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .bind(format!("api-{}", monitor_id.simple()))
        .bind(status_op_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
                 ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW() - INTERVAL '2 days', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(monitor_id)
        .bind(status_op_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "StatusPage"
                 ("_id", "version", "projectId", "name", "slug", "pageTitle", "isPublicStatusPage", "showUptimeHistoryInDays", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Content Status', $3, 'Content Status Page', true, 14, NOW(), NOW())"#,
        )
        .bind(page_id)
        .bind(project_id)
        .bind(format!("spc-{}", page_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "StatusPageGroup"
                 ("_id", "version", "projectId", "statusPageId", "name", "slug", "order", "showUptimePercent", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Core Services', $4, 1, true, NOW(), NOW())"#,
        )
        .bind(group_id)
        .bind(project_id)
        .bind(page_id)
        .bind(format!("grp-{}", group_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Edge Fleet', $3, NOW(), NOW())"#,
        )
        .bind(monitor_group_id)
        .bind(project_id)
        .bind(format!("mg-{}", monitor_group_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "MonitorGroupResource" ("_id", "version", "projectId", "monitorGroupId", "monitorId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(monitor_group_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "StatusPageResource"
                 ("_id", "version", "projectId", "statusPageId", "statusPageGroupId", "monitorId", "displayName", "order", "showUptimePercent", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'Public API', 1, true, NOW(), NOW())"#,
        )
        .bind(resource_id)
        .bind(project_id)
        .bind(page_id)
        .bind(group_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "StatusPageResource"
                 ("_id", "version", "projectId", "statusPageId", "monitorGroupId", "displayName", "order", "showUptimePercent", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Edge Fleet', 2, true, NOW(), NOW())"#,
        )
        .bind(mg_resource_id)
        .bind(project_id)
        .bind(page_id)
        .bind(monitor_group_id)
        .execute(&pool)
        .await?;

        let in_mem = PlatformDomainState::in_memory();
        let cfg = PlatformConfig::default();
        let store = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));
        let state = PlatformDomainState::with_components(
            cfg,
            store,
            in_mem.data_source_executor.clone(),
            in_mem.oauth_provider.clone(),
            in_mem.health_probe.clone(),
        );

        let ov = overview(
            &state,
            &Method::GET,
            &RequestHeaders::anonymous(HeaderMap::new()),
            &page_id.to_string(),
            &OverviewQuery::default(),
            &Bytes::new(),
        )
        .await?;
        assert_eq!(ov.status(), StatusCode::OK);

        let end = chrono::Utc::now();
        let start = end - chrono::Duration::days(7);
        let up = uptime(
            &state,
            &RequestHeaders::anonymous(HeaderMap::new()),
            &page_id.to_string(),
            start,
            end,
        )
        .await?;
        assert!(up["groupUptimes"].is_array());
        assert_eq!(up["groupUptimes"].as_array().map(Vec::len), Some(1));

        // Cleanup
        let _ = sqlx::query(r#"DELETE FROM "StatusPageResource" WHERE "_id" = $1"#)
            .bind(resource_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "StatusPageGroup" WHERE "_id" = $1"#)
            .bind(group_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "StatusPage" WHERE "_id" = $1"#)
            .bind(page_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "MonitorStatusTimeline" WHERE "monitorId" = $1"#)
            .bind(monitor_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "MonitorStatus" WHERE "projectId" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        Ok(())
    }

    #[test]
    fn build_status_page_summary_from_overview_covers_resources_groups_maintenance_incidents_and_episodes(
    ) {
        let overview = json!({
            "monitorStatuses": [
                { "_id": "st-op", "name": "Operational", "color": "#2ab57d", "isOperationalState": true },
                { "_id": "st-down", "name": "Offline", "color": "#ff0000", "isOperationalState": false }
            ],
            "notMonitoredResourceIds": ["res-unmon"],
            "monitorGroupCurrentStatuses": { "mg-1": "st-down" },
            "monitorsInGroup": { "mg-1": ["mon-g1"] },
            "resourceGroups": [
                { "_id": "grp-root", "name": "Core" },
                { "_id": "grp-child", "name": "Edge", "parentStatusPageGroupId": "grp-root" }
            ],
            "statusPageResources": [
                {
                    "_id": "res-1",
                    "displayName": "Checkout API",
                    "monitorId": "mon-1",
                    "monitor": { "_id": "mon-1", "name": "Fallback Name", "currentMonitorStatusId": "st-down" },
                    "statusPageGroupId": "grp-child",
                    "showCurrentStatus": true
                },
                {
                    "_id": "res-grp",
                    "displayName": "Edge Fleet",
                    "monitorGroupId": "mg-1",
                    "showCurrentStatus": true
                },
                {
                    "_id": "res-unmon",
                    "monitor": { "_id": "mon-u", "name": "Legacy Worker" },
                    "monitorId": "mon-u",
                    "showCurrentStatus": true
                },
                {
                    "_id": "res-hidden",
                    "displayName": "Hidden Status",
                    "monitorId": "mon-h",
                    "showCurrentStatus": false
                }
            ],
            "scheduledMaintenanceStates": [
                { "_id": "ms-ongoing", "name": "Ongoing", "isOngoingState": true },
                { "_id": "ms-sched", "name": "Scheduled", "isScheduledState": true },
                { "_id": "ms-ended", "name": "Ended", "isEndedState": true }
            ],
            "scheduledMaintenanceEvents": [
                {
                    "_id": "ev-ongoing",
                    "title": "DB Upgrade",
                    "currentScheduledMaintenanceStateId": "ms-ongoing",
                    "startsAt": "2026-12-20T00:00:00Z",
                    "endsAt": "2026-12-20T02:00:00Z",
                    "monitors": [{ "_id": "mon-1" }]
                },
                {
                    "_id": "ev-upcoming",
                    "title": "Router Swap",
                    "currentScheduledMaintenanceState": { "_id": "ms-sched", "name": "Scheduled" },
                    "startsAt": "2026-12-25T00:00:00Z",
                    "endsAt": "2026-12-25T02:00:00Z",
                    "monitors": ["mon-g1"]
                },
                {
                    "_id": "ev-ended",
                    "title": "Old Maint",
                    "currentScheduledMaintenanceStateId": "ms-ended",
                    "monitors": ["mon-1"]
                }
            ],
            "incidentListMode": "incidents",
            "activeIncidents": [
                {
                    "_id": "inc-1",
                    "title": "Checkout Outage",
                    "declaredAt": "2026-12-20T01:00:00Z",
                    "currentIncidentState": { "name": "Investigating", "isResolvedState": false },
                    "incidentSeverity": { "name": "Critical" },
                    "monitors": [{ "_id": "mon-1" }]
                },
                {
                    "_id": "inc-resolved",
                    "title": "Resolved Issue",
                    "currentIncidentState": { "name": "Resolved", "isResolvedState": true },
                    "monitors": []
                }
            ],
            "overallStatus": { "name": "Offline", "color": "#ff0000", "isOperationalState": false }
        });

        let summary = build_status_page_summary_from_overview(&overview);
        assert_eq!(summary["resources"].as_array().map(Vec::len), Some(4));
        assert_eq!(summary["resources"][0]["isUnderMaintenance"], json!(true));
        assert_eq!(
            summary["resources"][1]["currentStatus"]["name"],
            json!("Offline")
        );
        assert!(summary["resources"][2]["currentStatus"].is_null());
        assert!(summary["resources"][3]["currentStatus"].is_null());
        assert_eq!(
            summary["ongoingScheduledMaintenance"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(
            summary["upcomingScheduledMaintenance"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(summary["activeIncidents"].as_array().map(Vec::len), Some(1));

        // Episodes mode reads `activeEpisodes` instead of `activeIncidents`.
        let mut ep_overview = overview;
        ep_overview["incidentListMode"] = json!("episodes");
        ep_overview["activeEpisodes"] = json!([
            {
                "_id": "ep-1",
                "title": "Multi-region Incident Episode",
                "createdAt": "2026-12-20T01:30:00Z",
                "currentIncidentState": { "name": "Monitoring", "isResolvedState": false },
                "incidentSeverity": { "name": "Major" },
                "monitors": ["mon-g1"]
            }
        ]);
        let ep_summary = build_status_page_summary_from_overview(&ep_overview);
        assert_eq!(
            ep_summary["activeIncidents"].as_array().map(Vec::len),
            Some(1)
        );
        assert_eq!(
            ep_summary["activeIncidents"][0]["title"],
            json!("Multi-region Incident Episode")
        );
    }
}
