//! The monitors that Monitor This OneUptime makes in the project that watches OneUptime: one for
//! each of the alerts to start from (`SelfMonitoringAlertRules.ts`), as **Monitors > Import**
//! makes one of a Prometheus rule.
//!
//! The import is TypeScript. `starter_monitors.json` holds what it writes, with a mark where a
//! monitor has an id, and `RustStarterMonitors.test.ts` keeps it the same.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

const STARTER_MONITORS: &str = include_str!("starter_monitors.json");

/// A monitor to start with.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StarterMonitor {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) monitor_type: String,
    pub(super) monitor_steps: Value,
}

/// What the monitors name of their project.
#[derive(Debug, Clone, Copy)]
pub(super) struct AlertSeeds {
    pub(super) operational_status_id: Uuid,
    /// The status between operational and offline, or offline where there is none.
    pub(super) degraded_status_id: Uuid,
    pub(super) critical_alert_severity_id: Option<Uuid>,
    pub(super) warning_alert_severity_id: Option<Uuid>,
}

/// The monitors for the project that `seeds` are of.
pub(super) fn starter_monitors(
    seeds: &AlertSeeds,
) -> Result<Vec<StarterMonitor>, serde_json::Error> {
    let mut monitors: Vec<StarterMonitor> = serde_json::from_str(STARTER_MONITORS)?;
    for monitor in &mut monitors {
        put_ids(&mut monitor.monitor_steps, seeds, &mut HashMap::new());
    }
    Ok(monitors)
}

/// Puts an id in place of each mark in `value`: the project's, or a new one, the same for the
/// same mark.
fn put_ids(value: &mut Value, seeds: &AlertSeeds, made: &mut HashMap<String, Uuid>) {
    match value {
        Value::String(text) => {
            let id = match text.as_str() {
                "{{operational status}}" => Some(seeds.operational_status_id),
                "{{degraded status}}" => Some(seeds.degraded_status_id),
                "{{critical severity}}" => seeds.critical_alert_severity_id,
                "{{warning severity}}" => seeds.warning_alert_severity_id,
                own if own.starts_with("{{id ") => {
                    Some(*made.entry(own.to_string()).or_insert_with(Uuid::new_v4))
                }
                _ => return,
            };
            *value = id.map_or(Value::Null, |id| Value::String(id.to_string()));
        }
        Value::Array(entries) => {
            for entry in entries {
                put_ids(entry, seeds, made);
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                put_ids(field, seeds, made);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Every text in `value` that is an id, and every one that is still a mark.
    fn ids_and_marks(value: &Value, ids: &mut Vec<Uuid>, marks: &mut Vec<String>) {
        match value {
            Value::String(text) => match Uuid::parse_str(text) {
                Ok(id) => ids.push(id),
                Err(_) if text.starts_with("{{") && text.ends_with("}}") => {
                    marks.push(text.clone());
                }
                Err(_) => {}
            },
            Value::Array(entries) => {
                for entry in entries {
                    ids_and_marks(entry, ids, marks);
                }
            }
            Value::Object(fields) => {
                for field in fields.values() {
                    ids_and_marks(field, ids, marks);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn each_monitor_has_the_ids_of_its_project_and_new_ones_of_its_own(
    ) -> Result<(), serde_json::Error> {
        let seeds = AlertSeeds {
            operational_status_id: Uuid::new_v4(),
            degraded_status_id: Uuid::new_v4(),
            critical_alert_severity_id: Some(Uuid::new_v4()),
            warning_alert_severity_id: Some(Uuid::new_v4()),
        };
        let mut own = HashSet::new();
        // Those that are made a second time have others.
        let mut made = starter_monitors(&seeds)?;
        made.extend(starter_monitors(&seeds)?);
        assert_eq!(made.len(), 12);
        for monitor in &made {
            let (mut ids, mut marks) = (Vec::new(), Vec::new());
            ids_and_marks(&monitor.monitor_steps, &mut ids, &mut marks);
            assert_eq!(marks, Vec::<String>::new(), "{}", monitor.name);
            let severity = if monitor.name == "OneUptimeCriticalJobFailing" {
                seeds.critical_alert_severity_id
            } else {
                seeds.warning_alert_severity_id
            };
            let of_the_project = [
                Some(seeds.operational_status_id),
                Some(seeds.degraded_status_id),
                severity,
            ];
            for id in of_the_project.into_iter().flatten() {
                assert!(ids.contains(&id), "{}: {ids:?}", monitor.name);
            }
            ids.retain(|id| !of_the_project.contains(&Some(*id)));
            // Its step, its criteria and its alert.
            assert_eq!(ids.len(), 3, "{}", monitor.name);
            assert!(ids.into_iter().all(|id| own.insert(id)), "{}", monitor.name);
        }
        Ok(())
    }
}
