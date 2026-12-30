//! `POST /status-page/uptime/:statusPageId` (`StatusPageAPI.ts`): the uptime of a page's resources
//! and groups over a range, and the status each has now.

use super::*;
use crate::node_rows::{flag, id, object_id, related, row_json, text, NodeRow};
use crate::state::PlatformDomainState;
use crate::status_page_uptime::{measure_range, round_down_to_precision, RangeUptime};
use crate::{PlatformError, RequestHeaders};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::js::json_number;
use ou_model_hooks::service_hours::ServiceHours;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// A resource's uptime as it is answered, with what its groups are worked out from.
struct ResourceUptime {
    percent: Option<f64>,
    is_monitored: bool,
    answer: Value,
}

/// The uptime of the page's resources and groups from `start` to `end`, for a reader who may read
/// the page.
pub(crate) async fn uptime(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    status_page_id: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Value, PlatformError> {
    let page = readable_page(state, headers, status_page_id).await?;
    let shown = load_page_resources(state, page.id).await?;
    let service_hours = service_hours_of(state, &shown.page).await?;
    let hours = service_hours.as_ref();
    let measured = measure_shown_resources(state, &shown, hours, start, end).await?;
    let mut answer = uptime_answer(&shown, &measured, start, end);
    if let Some((answer, hours)) = answer.as_object_mut().zip(hours) {
        answer.extend(hours.told());
    }
    Ok(answer)
}

/// Measures the monitors and the monitor groups whose resource shows its uptime, over the page's
/// service hours.
async fn measure_shown_resources(
    state: &PlatformDomainState,
    shown: &PageResources,
    service_hours: Option<&ServiceHours>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<RangeUptime, PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(RangeUptime::default());
    };
    let mut monitors: Vec<Uuid> = Vec::new();
    let mut shown_groups: HashSet<Uuid> = HashSet::new();
    for resource in &shown.resources {
        if !flag(resource, "showUptimePercent") {
            continue;
        }
        if related(resource, "monitor").is_some() {
            monitors.extend(id(resource, "monitorId"));
        } else {
            shown_groups.extend(id(resource, "monitorGroupId"));
        }
    }
    let groups: Vec<(Uuid, Vec<Uuid>)> = shown
        .monitor_groups
        .iter()
        .filter(|(group_id, _)| shown_groups.contains(group_id))
        .map(|(group_id, members)| {
            let members = members.iter().filter_map(|row| id(row, "monitorId"));
            (*group_id, members.collect())
        })
        .collect();
    let measured = measure_range(
        pool,
        &monitors,
        &groups,
        &shown.statuses.downtime_status_ids,
        service_hours,
        (start, end),
        state.config.now(),
    )
    .await?;
    Ok(measured)
}

fn uptime_answer(
    shown: &PageResources,
    measured: &RangeUptime,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Value {
    let statuses: HashMap<Uuid, &NodeRow> = rows_by_id(&shown.monitor_statuses);
    let not_monitored: HashSet<&str> = shown
        .statuses
        .not_monitored_resource_ids
        .iter()
        .map(String::as_str)
        .collect();

    let groups: HashMap<Uuid, &NodeRow> = rows_by_id(&shown.resource_groups);
    let mut ungrouped: Vec<Value> = Vec::new();
    let mut resources_of: HashMap<Uuid, Vec<ResourceUptime>> = HashMap::new();
    for resource in &shown.resources {
        let Some(uptime) = resource_uptime(shown, measured, &statuses, &not_monitored, resource)
        else {
            continue;
        };
        match id(resource, "statusPageGroupId") {
            None => ungrouped.push(uptime.answer),
            Some(group_id) => resources_of.entry(group_id).or_default().push(uptime),
        }
    }

    let mut children_of: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for group in &shown.resource_groups {
        let parent = id(group, "parentStatusPageGroupId").filter(|id| groups.contains_key(id));
        if let (Some(group_id), Some(parent)) = (id(group, "_id"), parent) {
            children_of.entry(parent).or_default().push(group_id);
        }
    }
    let group_statuses = compute_group_statuses_for_page(
        &shown.resource_groups,
        &shown.resources,
        &shown.monitor_statuses,
        &statuses,
        &shown.statuses.monitor_group_statuses,
        &not_monitored,
        operational_status(&shown.monitor_statuses),
    );
    let group_uptimes: Vec<Value> = shown
        .resource_groups
        .iter()
        .filter_map(|group| {
            let group_id = id(group, "_id")?;
            let beneath: Vec<&ResourceUptime> = group_and_descendants(group_id, &children_of)
                .iter()
                .filter_map(|id| resources_of.get(id))
                .flatten()
                .collect();
            let status = group_statuses.get(&group_id).copied().flatten();
            let own = resources_of.get(&group_id).map(Vec::as_slice);
            Some(group_uptime(group, own.unwrap_or(&[]), &beneath, status))
        })
        .collect();

    json!({
        "statusPageResourceUptimes": ungrouped,
        "groupUptimes": group_uptimes,
        "startDate": iso_text(start),
        "endDate": iso_text(end),
    })
}

/// A resource's uptime and status; none of one that names neither a monitor nor a monitor group.
fn resource_uptime(
    shown: &PageResources,
    measured: &RangeUptime,
    statuses: &HashMap<Uuid, &NodeRow>,
    not_monitored: &HashSet<&str>,
    resource: &NodeRow,
) -> Option<ResourceUptime> {
    let resource_id = text(resource, "_id");
    let (status_id, totals) = match related(resource, "monitor") {
        Some(monitor) => (
            id(monitor, "currentMonitorStatusId"),
            id(resource, "monitorId").and_then(|id| measured.monitors.get(&id)),
        ),
        None => {
            let group_id = id(resource, "monitorGroupId")?;
            (
                shown
                    .statuses
                    .monitor_group_statuses
                    .get(&group_id)
                    .copied(),
                measured.monitor_groups.get(&group_id),
            )
        }
    };
    let is_monitored = !not_monitored.contains(resource_id);
    let current_status = if is_monitored && flag(resource, "showCurrentStatus") {
        status_answer(status_id.and_then(|id| statuses.get(&id)).copied())
    } else {
        Value::Null
    };
    // The time its monitoring was on counts, also while it is off now.
    let percent = totals
        .filter(|_| flag(resource, "showUptimePercent"))
        .and_then(|totals| totals.percent(text(resource, "uptimePercentPrecision")));
    Some(ResourceUptime {
        percent,
        is_monitored,
        answer: json!({
            "statusPageResourceId": object_id(resource_id),
            "uptimePercent": percent.map(json_number),
            "statusPageResourceName": text(resource, "displayName"),
            "currentStatus": current_status,
            "isMonitored": is_monitored,
        }),
    })
}

/// A group's own resources, and the uptime and status of everything beneath it.
fn group_uptime(
    group: &NodeRow,
    own: &[ResourceUptime],
    beneath: &[&ResourceUptime],
    status: Option<&NodeRow>,
) -> Value {
    let is_monitored = beneath.is_empty() || beneath.iter().any(|resource| resource.is_monitored);
    let measured: Vec<f64> = beneath
        .iter()
        .filter_map(|resource| resource.percent)
        .collect();
    let percent = (flag(group, "showUptimePercent") && !measured.is_empty()).then(|| {
        let average = measured.iter().sum::<f64>() / measured.len() as f64;
        round_down_to_precision(average, text(group, "uptimePercentPrecision"))
    });
    let current_status = if is_monitored && flag(group, "showCurrentStatus") {
        status_answer(status)
    } else {
        Value::Null
    };
    json!({
        "statusPageGroupId": object_id(text(group, "_id")),
        "parentStatusPageGroupId": id(group, "parentStatusPageGroupId")
            .map(|parent| object_id(&parent.to_string())),
        "uptimePercent": percent.map(json_number),
        "statusPageResourceUptimes": own.iter().map(|resource| &resource.answer).collect::<Vec<_>>(),
        "statusPageGroupName": group.get("name"),
        "currentStatus": current_status,
        "isMonitored": is_monitored,
    })
}

/// A monitor status as it is answered; what is checked and has none is operational.
fn status_answer(status: Option<&NodeRow>) -> Value {
    match status {
        Some(status) => row_json(&MONITOR_STATUS_SELECT, status),
        None => json!({
            "name": "Operational",
            "color": { "_type": "Color", "value": "#2ab57d" },
            "isOperationalState": true,
        }),
    }
}

/// The status a resource counts as whose monitor has none (`getDefaultOperationalStatus`).
fn operational_status(statuses: &[NodeRow]) -> Option<&NodeRow> {
    statuses
        .iter()
        .find(|status| flag(status, "isOperationalState"))
        .or_else(|| statuses.first())
}

/// `StatusPageGroupTreeUtil.getGroupAndDescendants`, each once, also when groups form a circle.
fn group_and_descendants(group_id: Uuid, children_of: &HashMap<Uuid, Vec<Uuid>>) -> Vec<Uuid> {
    let mut seen = HashSet::from([group_id]);
    let mut found = vec![group_id];
    let mut at = 0;
    while let Some(children) = found.get(at).map(|id| children_of.get(id)) {
        for child in children.into_iter().flatten() {
            if seen.insert(*child) {
                found.push(*child);
            }
        }
        at += 1;
    }
    found
}

fn rows_by_id(rows: &[NodeRow]) -> HashMap<Uuid, &NodeRow> {
    rows.iter()
        .filter_map(|row| Some((id(row, "_id")?, row)))
        .collect()
}

/// A moment as JavaScript's `toISOString` writes it.
fn iso_text(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status_page_uptime::UptimeTotals;

    fn row(value: Value) -> NodeRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn totals(covered_seconds: f64, downtime_seconds: f64) -> UptimeTotals {
        UptimeTotals {
            covered_seconds,
            downtime_seconds,
        }
    }

    /// `StatusPageAPI.ts` 2321-2800, on rows as the database holds them: a parent group whose own
    /// resource was never measured, and a nested group whose monitor is offline.
    #[test]
    fn a_group_covers_everything_beneath_it() {
        let [operational, offline, parent, child] = [(); 4].map(|()| Uuid::new_v4());
        let [down, never_measured, page_monitor_group, member] = [(); 4].map(|()| Uuid::new_v4());
        let resource = |name: &str, group: Option<Uuid>, monitor: Uuid, status: Uuid| {
            row(json!({
                "_id": Uuid::new_v4(), "displayName": name, "statusPageGroupId": group,
                "monitorId": monitor, "showUptimePercent": true, "showCurrentStatus": true,
                "monitor": {
                    "_id": monitor, "currentMonitorStatusId": status, "monitorType": "Manual",
                },
            }))
        };
        let mut resources = vec![
            resource("Database", Some(child), down, offline),
            resource("New service", Some(parent), never_measured, operational),
            row(json!({
                "_id": Uuid::new_v4(), "displayName": "Edge", "monitorGroupId": page_monitor_group,
                "showUptimePercent": true, "showCurrentStatus": false,
                "uptimePercentPrecision": "99% (No Decimal)",
            })),
            // Its monitor is gone: nothing is left to show.
            row(
                json!({ "_id": Uuid::new_v4(), "displayName": "Gone", "monitorId": Uuid::new_v4() }),
            ),
        ];
        let group = |id: Uuid, name: &str, parent: Option<Uuid>| {
            row(json!({
                "_id": id, "name": name, "parentStatusPageGroupId": parent,
                "showUptimePercent": true, "showCurrentStatus": true,
            }))
        };
        let resource_groups = vec![
            group(parent, "Platform", None),
            group(child, "Storage", Some(parent)),
        ];
        let monitor_statuses = vec![
            row(
                json!({ "_id": operational, "name": "Operational", "priority": 1, "isOperationalState": true }),
            ),
            row(
                json!({ "_id": offline, "name": "Offline", "priority": 5, "isOfflineState": true }),
            ),
        ];
        let monitor_groups = vec![(
            page_monitor_group,
            vec![row(json!({
                "monitorId": member,
                "monitor": {
                    "_id": member, "currentMonitorStatusId": operational, "monitorType": "Manual",
                },
            }))],
        )];
        let page = NodeRow::new();
        let statuses = compute_overview_resource_statuses(
            &page,
            &monitor_statuses,
            &resource_groups,
            &mut resources,
            &monitor_groups,
            &members_by_group(&monitor_groups),
        );
        let shown = PageResources {
            page,
            monitor_statuses,
            resource_groups,
            resources,
            monitor_groups,
            statuses,
        };
        let measured = RangeUptime {
            monitors: HashMap::from([
                (down, totals(2000.0, 100.0)),
                (never_measured, totals(0.0, 0.0)),
            ]),
            monitor_groups: HashMap::from([(page_monitor_group, totals(2000.0, 411.0))]),
        };

        let now = Utc::now();
        let answer = uptime_answer(&shown, &measured, now, now);
        let ungrouped = &answer["statusPageResourceUptimes"];
        assert_eq!(ungrouped.as_array().map(Vec::len), Some(1), "{ungrouped}");
        assert_eq!(ungrouped[0]["uptimePercent"], json!(79));
        assert_eq!(ungrouped[0]["currentStatus"], Value::Null);
        let [platform, storage] = [0, 1].map(|at| &answer["groupUptimes"][at]);
        assert_eq!(platform["parentStatusPageGroupId"], Value::Null);
        assert_eq!(
            storage["parentStatusPageGroupId"],
            object_id(&parent.to_string())
        );
        // Nothing was measured of its own resource, so the parent is what the nested group is.
        assert_eq!(
            platform["statusPageResourceUptimes"][0]["uptimePercent"],
            Value::Null
        );
        for group in [platform, storage] {
            assert_eq!(group["uptimePercent"], json!(95), "{group}");
            assert_eq!(group["currentStatus"]["name"], json!("Offline"), "{group}");
            assert_eq!(group["isMonitored"], json!(true), "{group}");
        }
    }

    #[test]
    fn groups_in_a_circle_are_each_visited_once() {
        let [first, second] = [(); 2].map(|()| Uuid::new_v4());
        let children_of = HashMap::from([(first, vec![second]), (second, vec![first])]);
        assert_eq!(group_and_descendants(first, &children_of), [first, second]);
    }
}
