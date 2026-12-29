//! What a save completes in the steps of a monitor or a monitor template before they are stored
//! (`onBeforeCreate` and `onBeforeUpdate` of `MonitorService` and `MonitorTemplateService`).
//!
//! The Dashboard sends all of it. The API, Terraform and an assistant do not have to:
//!
//! - every step, criteria and incident or alert template gets an id (`monitor_steps_identity`);
//! - a step that watches a host, a cluster or a vCenter is tied to it (`infrastructure_binding`);
//! - a query of a cloud resource whose metric is the sum of its parts reads the sum, when it
//!   does not say how to read it (`MetricQueryCloudAggregation`): the average queue of a
//!   namespace holds 2 dead letters when one of its 20 queues holds 40;
//! - a criteria's active hours are on the days they name (`MonitorStepsActiveHoursDays`).

use crate::infrastructure_binding::bind_steps;
use crate::monitor_steps_identity::{
    assign_monitor_steps_ids, criteria_in, criteria_in_mut, names_default_status, non_empty_str,
    steps_in_mut,
};
use crate::resource_defaults::find_default_operational_status_id;
use crate::weekly_windows::{
    hold_value_to_its_days, known_zone, windows_held_before, WrittenWindowsCheck,
};
use ou_db_pg::{
    find_table, relation_id, CreateBy, DbError, InteractionProps, PgRow, PgService, UpdateBy,
};
use ou_monitor_text::cloud_totals::summed_resource;
use ou_monitor_text::rolling_time::parse_rolling_time_seconds;
use serde_json::{json, Map, Value};

const STEPS: &str = "monitorSteps";
const HOURS: &str = "activeHours";
const HOURS_TIMEZONE: &str = "activeHoursTimezone";

/// The longest window of a Metrics step that is read minute by minute, in seconds
/// (`AggregationIntervalUtil`).
const LONGEST_READ_BY_THE_MINUTE: i64 = 3 * 60 * 60;

/// The records a write of steps is for, as far as they are alike.
#[derive(Debug, Clone, Copy, Default)]
pub struct WrittenFor<'a> {
    /// Their project.
    pub project_id: Option<&'a str>,
    /// Their type, when they are monitors: a template is tied to no resource.
    pub monitor_type: Option<&'a str>,
    /// The steps the write replaces, when it is for one record.
    pub stored: Option<&'a Value>,
}

/// Completes the steps a write sends, but for the active hours of their criteria, which may be
/// refused.
pub async fn complete_steps(
    service: &PgService,
    steps: &mut Value,
    written_for: WrittenFor<'_>,
) -> Result<(), DbError> {
    let WrittenFor {
        project_id,
        monitor_type,
        stored,
    } = written_for;
    let names_status = names_default_status(steps) || stored.is_some_and(names_default_status);
    let default_status_id = match project_id {
        Some(project_id) if !names_status => {
            find_default_operational_status_id(service, project_id).await?
        }
        _ => None,
    };
    assign_monitor_steps_ids(steps, stored, default_status_id.as_deref());
    if let (Some(project_id), Some(monitor_type)) = (project_id, monitor_type) {
        bind_steps(service, project_id, monitor_type, steps, stored).await?;
    }
    add_missing_aggregations(steps);
    Ok(())
}

/// Whether each check of a Metrics step reads its window minute by minute
/// (`getMetricMonitorReadInterval`), as it does the minute of a step that names no window.
fn is_read_by_the_minute(metric_monitor: &Map<String, Value>) -> bool {
    let is_read_whole = metric_monitor.get("aggregatesWholeWindow") == Some(&Value::Bool(true));
    let window = metric_monitor.get("rollingTime").and_then(Value::as_str);
    let window = window.and_then(parse_rolling_time_seconds);
    !is_read_whole && window.is_none_or(|seconds| seconds <= LONGEST_READ_BY_THE_MINUTE)
}

/// Gives each query of a cloud resource that names no aggregation the sum, where the metric it
/// reads is the sum of the resource's parts (`fillMissingAggregationsOfSteps`).
pub(crate) fn add_missing_aggregations(steps: &mut Value) {
    for step in steps_in_mut(steps) {
        let Some(metric_monitor) = step.get_mut("metricMonitor").and_then(Value::as_object_mut)
        else {
            continue;
        };
        let is_read_by_the_minute = is_read_by_the_minute(metric_monitor);
        let queries = metric_monitor
            .get_mut("metricViewConfig")
            .and_then(|view| view.get_mut("queryConfigs")?.as_array_mut());
        for query in queries.into_iter().flatten() {
            let Some(filter) = query
                .pointer_mut("/metricQueryData/filterData")
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            // The key's name is misspelt, and a check reads it under the right one too.
            let names_one = ["aggegationType", "aggregationType"]
                .iter()
                .any(|key| non_empty_str(filter.get(*key)).is_some());
            let metric = filter.get("metricName").and_then(Value::as_str);
            let adds_up = metric.is_some_and(|metric| {
                summed_resource(filter.get("attributes").and_then(Value::as_object))
                    .is_some_and(|(resource, _)| resource.adds_up(metric, is_read_by_the_minute))
            });
            if adds_up && !names_one {
                filter.insert("aggegationType".to_string(), json!("Sum"));
            }
        }
    }
}

/// Holds the active hours of each criteria to the days they name, on the clock of its zone, or
/// says why they are refused (`MonitorStepsActiveHoursDays.holdToTheirDays`). A window that is
/// in `held_before`, in any criteria, is not judged again. Hours in no zone OneUptime knows are
/// on no clock, and are left as they are.
fn hold_active_hours(steps: &mut Value, held_before: &[&Value]) -> Result<(), DbError> {
    for criteria in criteria_in_mut(steps) {
        let zone = criteria.get(HOURS_TIMEZONE).and_then(Value::as_str);
        let Some(hours) = criteria.get(HOURS).filter(|_| known_zone(zone).is_some()) else {
            continue;
        };
        let windows: Vec<Value> = held_before
            .iter()
            .flat_map(|steps| criteria_in(steps))
            .flat_map(|held| {
                let held_in = held.get(HOURS_TIMEZONE).and_then(Value::as_str);
                windows_held_before(held.get(HOURS), held_in, zone)
            })
            .collect();
        let check = WrittenWindowsCheck {
            timezone: zone,
            held_before: &windows,
            field: HOURS,
            timezone_owner: "the criteria's",
            days_rule: "A window of active hours is on the days it names",
        };
        let held = hold_value_to_its_days(hours, &check).map_err(|refusal| match refusal {
            DbError::BadData(why) => {
                let name = criteria.get("name").and_then(Value::as_str);
                let name = name.unwrap_or_default();
                DbError::BadData(format!(
                    "The active hours of criteria \"{name}\" were not saved. {why}"
                ))
            }
            other => other,
        })?;
        criteria.insert(HOURS.to_string(), held);
    }
    Ok(())
}

/// Holds the active hours in the steps of a monitor to their days. The windows that the monitor
/// or its template holds already are not judged again; the template is read only for steps that
/// would be refused without it.
pub(crate) async fn hold_active_hours_of_monitor(
    service: &PgService,
    steps: &mut Value,
    stored: Option<&Value>,
    template_id: Option<&str>,
) -> Result<(), DbError> {
    let held: Vec<&Value> = stored.into_iter().collect();
    let Err(refusal) = hold_active_hours(steps, &held) else {
        return Ok(());
    };
    let Some(template_id) = template_id else {
        return Err(refusal);
    };
    let of_template = steps_of_template(service, template_id).await?;
    let held: Vec<&Value> = stored.into_iter().chain(&of_template).collect();
    hold_active_hours(steps, &held)
}

/// The steps a monitor template holds, to compare what one of its monitors is written with.
pub(crate) async fn steps_of_template(
    service: &PgService,
    template_id: &str,
) -> Result<Option<Value>, DbError> {
    let Some(table) = find_table("MonitorTemplate") else {
        return Ok(None);
    };
    let query = Map::from_iter([("_id".to_string(), json!(template_id))]);
    let select = Map::from_iter([(STEPS.to_string(), Value::Bool(true))]);
    let root = InteractionProps::root_no_hooks();
    let mut found = service
        .find_by(table, query, Some(&select), None, 0, 1, &root, false)
        .await?;
    let template = found.rows.first_mut();
    Ok(template.and_then(|template| template.remove(STEPS)))
}

/// The steps a write sends; none for one that clears them.
pub(crate) fn written_steps(data: &mut PgRow) -> Option<&mut Value> {
    data.get_mut(STEPS).filter(|steps| !steps.is_null())
}

/// Completes the steps a new monitor template comes with. Every monitor made or synced from it
/// takes them, ids and all.
pub async fn complete_steps_of_new_template(
    service: &PgService,
    create_by: &mut CreateBy,
) -> Result<(), DbError> {
    let tenant = create_by.props.normalized_tenant_id();
    let project_id = tenant.or_else(|| project_of(&create_by.data));
    let Some(steps) = written_steps(&mut create_by.data) else {
        return Ok(());
    };
    let written_for = WrittenFor {
        project_id: project_id.as_deref(),
        ..WrittenFor::default()
    };
    complete_steps(service, steps, written_for).await?;
    hold_active_hours(steps, &[])
}

/// Completes the steps an update gives the `templates` it writes, which hold their `projectId`
/// and their `monitorSteps`.
pub async fn complete_steps_of_templates(
    service: &PgService,
    update_by: &mut UpdateBy,
    templates: &[PgRow],
) -> Result<(), DbError> {
    let Some(steps) = written_steps(&mut update_by.data) else {
        return Ok(());
    };
    let project_id = only_one(templates.iter().filter_map(project_of));
    let written_for = WrittenFor {
        project_id: project_id.as_deref(),
        monitor_type: None,
        stored: stored_steps_of_one(templates),
    };
    complete_steps(service, steps, written_for).await?;
    for template in templates {
        let held: Vec<&Value> = template.get(STEPS).into_iter().collect();
        hold_active_hours(steps, &held)?;
    }
    Ok(())
}

/// The steps of the record a write is for, when it is for one.
pub(crate) fn stored_steps_of_one(records: &[PgRow]) -> Option<&Value> {
    match records {
        [record] => record.get(STEPS),
        _ => None,
    }
}

pub(crate) fn project_of(row: &PgRow) -> Option<String> {
    row.get("projectId").and_then(relation_id::read)
}

/// The value all of `values` are, when they are all one.
pub(crate) fn only_one(values: impl Iterator<Item = String>) -> Option<String> {
    let mut one = None;
    for value in values {
        if one.get_or_insert_with(|| value.clone()) != &value {
            return None;
        }
    }
    one
}

#[cfg(test)]
mod tests {
    use super::*;

    const OSLO: &str = "Europe/Oslo";
    const NEW_YORK: &str = "America/New_York";
    const HOURS_AT: &str = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value/activeHours/value";

    fn one_step(settings: &Value) -> Value {
        json!({"_type": "MonitorSteps", "value": {
            "monitorStepsInstanceArray": [{"_type": "MonitorStep", "value": settings}],
        }})
    }

    /// Steps whose criteria are judged in a window of the week each, in their own zone.
    fn judged_in(criteria: &[(&str, &str, &Value)]) -> Value {
        let criteria = criteria.iter().map(|(name, zone, window)| {
            let hours = json!({"_type": "RestrictionTimes", "value": {
                "restrictionType": "Weekly", "dayRestrictionTimes": null,
                "weeklyRestrictionTimes": [window],
            }});
            json!({"_type": "MonitorCriteriaInstance", "value": {
                "name": name, "activeHours": hours, "activeHoursTimezone": zone,
            }})
        });
        let criteria: Vec<Value> = criteria.collect();
        one_step(
            &json!({"monitorCriteria": {"_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": criteria,
            }}}),
        )
    }

    /// A window that says it is on a Monday.
    fn monday(from: &str, to: &str) -> Value {
        let at = |time| json!({"_type": "DateTime", "value": time});
        json!({
            "startDay": "Monday", "endDay": "Monday", "startTime": at(from), "endTime": at(to),
        })
    }

    #[test]
    fn only_a_query_that_reads_a_part_of_a_total_gets_an_aggregation() {
        let resource = |path: &str| {
            json!({"azuremonitor.resource_id":
                format!("/subscriptions/s1/resourceGroups/shop/providers/{path}")})
        };
        let namespace = resource("Microsoft.ServiceBus/namespaces/orders");
        let queue = resource("Microsoft.ServiceBus/namespaces/orders/queues/new");
        let event_hubs = resource("microsoft.eventhub/Namespaces/events");
        let virtual_machine = resource("Microsoft.Compute/virtualMachines/web-1");
        let (messages, waiting) = (
            "azure_incomingmessages_total",
            "azure_activemessages_average",
        );
        let past = |time: &str| json!({"rollingTime": time});
        let whole = json!({"rollingTime": "Past 15 Minutes", "aggregatesWholeWindow": true});
        for (step, metric, attributes, sums) in [
            (json!({}), messages, &namespace, true),
            (json!({}), waiting, &namespace, true),
            (past("Past 1 Day"), messages, &event_hubs, true),
            // An amount held adds up across the queues a minute at a time.
            (past("Past 3 Hours"), waiting, &namespace, true),
            (past("Past 6 Hours"), waiting, &namespace, false),
            (whole.clone(), messages, &namespace, true),
            (whole, waiting, &namespace, false),
            (
                json!({}),
                "azure_serversendlatency_average",
                &namespace,
                false,
            ),
            (json!({}), messages, &queue, false),
            (
                json!({}),
                "azure_percentage_cpu_average",
                &virtual_machine,
                false,
            ),
            (json!({}), messages, &json!({}), false),
        ] {
            for own in [
                json!({}),
                json!({"aggegationType": null}),
                json!({"aggegationType": ""}),
                json!({"aggegationType": "Avg"}),
                json!({"aggregationType": "Avg"}),
            ] {
                let mut filter = own.clone();
                filter["metricName"] = json!(metric);
                filter["attributes"] = attributes.clone();
                let mut step = step.clone();
                step["metricViewConfig"] =
                    json!({"queryConfigs": [{"metricQueryData": {"filterData": filter}}]});
                let mut steps = one_step(&json!({"metricMonitor": step}));
                let sent = steps.clone();
                add_missing_aggregations(&mut steps);

                let names_one = own.to_string().contains("Avg");
                let filter = "/value/monitorStepsInstanceArray/0/value/metricMonitor/metricViewConfig/queryConfigs/0/metricQueryData/filterData/aggegationType";
                if sums && !names_one {
                    assert_eq!(steps.pointer(filter), Some(&json!("Sum")), "{sent}");
                } else {
                    assert_eq!(steps, sent);
                }
            }
        }
        for unreadable in [
            json!(null),
            json!({}),
            json!({"metricViewConfig": null}),
            json!({"metricViewConfig": {"queryConfigs": null}}),
            json!({"metricViewConfig": {"queryConfigs": [null, {"metricQueryData": {}}]}}),
        ] {
            let mut steps = one_step(&json!({"metricMonitor": unreadable}));
            let sent = steps.clone();
            add_missing_aggregations(&mut steps);
            assert_eq!(steps, sent);
        }
    }

    #[test]
    fn each_criteria_is_held_to_its_days_in_its_own_zone() -> Result<(), DbError> {
        // Monday 00:30 to 08:00 in Oslo, which starts on Sunday in New York.
        let window = monday("2026-01-11T23:30:00.000Z", "2026-01-12T07:00:00.000Z");
        let mut steps = judged_in(&[("In Oslo", OSLO, &window)]);
        let sent = steps.clone();
        hold_active_hours(&mut steps, &[])?;
        assert_eq!(steps, sent);

        let mut steps = judged_in(&[
            ("In Oslo", OSLO, &window),
            ("In New York", NEW_YORK, &window),
        ]);
        let refused = hold_active_hours(&mut steps, &[])
            .err()
            .map(|err| err.to_string());
        let refused = refused.unwrap_or_default();
        let expected = "The active hours of criteria \"In New York\" were not saved. activeHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-11T23:30:00.000Z, a Sunday in America/New_York, the criteria's time zone, but its startDay is Monday. A window of active hours is on the days it names: ";
        assert!(refused.contains(expected), "{refused}");

        // A day left out is filled in; hours in no zone there is are left to their own check.
        let without_days = json!({
            "startTime": "2026-01-09T21:00:00.000Z", "endTime": "2026-01-10T05:00:00.000Z",
        });
        let mut steps = judged_in(&[("At night", OSLO, &without_days)]);
        hold_active_hours(&mut steps, &[])?;
        let mut held = without_days.clone();
        held["startDay"] = json!("Friday");
        held["endDay"] = json!("Saturday");
        let hours = steps
            .pointer(HOURS_AT)
            .map(|hours| &hours["weeklyRestrictionTimes"][0]);
        assert_eq!(hours, Some(&held));
        for zone in ["Mars/Olympus", ""] {
            let mut steps = judged_in(&[("Nowhere", zone, &without_days)]);
            let sent = steps.clone();
            hold_active_hours(&mut steps, &[])?;
            assert_eq!(steps, sent);
        }
        Ok(())
    }

    #[test]
    fn a_window_that_is_held_already_is_not_judged_again() {
        // Set as Monday in Warsaw, and read since from Sunday 19:00 in New York.
        let set = monday("2026-01-12T00:00:00.000Z", "2026-01-12T08:00:00.000Z");
        // The same hours on London's clock, as the form moves them.
        let moved = monday("2026-01-11T19:00:00.000Z", "2026-01-12T03:00:00.000Z");
        let held = judged_in(&[("Since renamed", NEW_YORK, &set)]);
        for (zone, window, held_before, is_taken) in [
            (NEW_YORK, &set, &[][..], false),
            (NEW_YORK, &set, &[&Value::Null, &held][..], true),
            ("Europe/London", &moved, &[][..], false),
            ("Europe/London", &moved, &[&held][..], true),
            ("America/Chicago", &set, &[&held][..], false),
        ] {
            let mut steps = judged_in(&[("Night shift", zone, window)]);
            let taken = hold_active_hours(&mut steps, held_before);
            assert_eq!(taken.is_ok(), is_taken, "{zone}: {taken:?}");
        }
    }
}
