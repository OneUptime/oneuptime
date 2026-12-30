//! The time zones a write names.
//!
//! A schedule, a report or a person whose zone nobody knows is read on UTC's clock, hours off and
//! without a word, so a write that names such a zone is refused. A zone in another case
//! ("america/new_york") is one, and stays as it was sent: Terraform takes a value that comes back
//! in another spelling for an error of its provider.

use crate::props::DbError;
use crate::query::ScopedQueryBranch;
use crate::{PgService, UpdateBy};
use ou_schema_ir::PgTableDescriptor;
use ou_tz::Tz;
use serde_json::{Map, Value};

/// The columns that hold a zone, or a list of zones, but for those that their table's hooks check,
/// in words of their own.
const ZONE_COLUMNS: &[(&str, &str)] = &[
    ("OnCallDutyPolicySchedule", "timezone"),
    ("ServiceLevelObjective", "serviceHoursTimezone"),
    ("StatusPage", "reportTimezone"),
    ("StatusPage", "serviceHoursTimezone"),
    ("StatusPage", "subscriberTimezones"),
    ("User", "timezone"),
];

/// Refuses a write that names a zone nobody knows, in a sentence that says which. No zone, or an
/// empty one, is a choice of its own.
pub(crate) fn refuse_unknown_time_zones(
    table: &PgTableDescriptor,
    data: &Map<String, Value>,
) -> Result<(), DbError> {
    let unknown = zones_named(table, data)
        .flat_map(|(_, value)| match value {
            Value::Array(zones) => zones.as_slice(),
            zone => std::slice::from_ref(zone),
        })
        .find_map(unknown_zone);
    match unknown {
        Some(zone) => Err(DbError::BadData(format!(
            "\"{zone}\" is not a time zone. Use an IANA time zone, such as Europe/London or America/New_York."
        ))),
        None => Ok(()),
    }
}

/// What `data` says of the columns that hold a zone.
fn zones_named<'a>(
    table: &'a PgTableDescriptor,
    data: &'a Map<String, Value>,
) -> impl Iterator<Item = (&'a String, &'a Value)> {
    data.iter()
        .filter(move |(column, _)| ZONE_COLUMNS.contains(&(table.table_name, column.as_str())))
}

impl PgService {
    /// [`refuse_unknown_time_zones`] for an update of the rows `branches` reach. A zone nobody
    /// knows that they have already may stay: their other settings can be changed, also by a
    /// client that sends every field.
    pub(crate) async fn refuse_new_unknown_time_zones(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
    ) -> Result<(), DbError> {
        if refuse_unknown_time_zones(table, &update_by.data).is_ok() {
            return Ok(());
        }
        let select = zones_named(table, &update_by.data)
            .map(|(column, _)| (column.clone(), Value::Bool(true)))
            .collect();
        let rows = self
            .rows_an_update_writes(table, update_by, branches, &select)
            .await?;
        let new = zones_named(table, &update_by.data)
            .filter(|(column, zone)| rows.iter().any(|row| row.get(*column) != Some(*zone)))
            .map(|(column, zone)| (column.clone(), zone.clone()))
            .collect();
        refuse_unknown_time_zones(table, &new)
    }
}

/// What `zone` names, when that is no zone. A list's form writes one as `{"value": name}`.
fn unknown_zone(zone: &Value) -> Option<String> {
    let name = match zone.get("value").unwrap_or(zone) {
        Value::Null => return None,
        Value::String(name) => name.trim().to_string(),
        other => other.to_string(),
    };
    (!name.is_empty() && name.parse::<Tz>().is_err()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use ou_schema_ir::pg_tables;
    use serde_json::json;

    /// The columns whose table's hooks refuse a zone nobody knows.
    const CHECKED_BY_THEIR_HOOKS: &[(&str, &str)] = &[
        ("AlertEpisodeOnCallRule", "workingHoursTimezone"),
        ("AlertOnCallRule", "workingHoursTimezone"),
        ("CloudCostReport", "timezone"),
        ("CloudOffHoursSchedule", "timezone"),
        ("GlobalConfig", "telemetryIngestionBudgetResetTimezone"),
        ("IncidentEpisodeOnCallRule", "workingHoursTimezone"),
        ("IncidentOnCallRule", "workingHoursTimezone"),
        ("Runbook", "scheduleTimezone"),
        ("ScheduledMaintenanceTemplate", "timezone"),
        ("ServiceLevelObjective", "timezone"),
        ("WorkspaceNotificationSummary", "timezone"),
    ];

    #[test]
    fn a_zone_nobody_knows_is_refused_by_name_and_no_other() {
        for (table, sent, unknown) in [
            ("User", json!({"timezone": "Asia/Kolkata"}), None),
            ("User", json!({"timezone": "Nope/Zone"}), Some("Nope/Zone")),
            ("User", json!({"timezone": 5}), Some("5")),
            ("User", json!({"timezone": "", "name": "Nope/Zone"}), None),
            (
                "OnCallDutyPolicySchedule",
                json!({"timezone": " america/new_york "}),
                None,
            ),
            ("OnCallDutyPolicySchedule", json!({"timezone": null}), None),
            (
                "OnCallDutyPolicySchedule",
                json!({"timezone": "GMT+25"}),
                Some("GMT+25"),
            ),
            (
                "StatusPage",
                json!({"subscriberTimezones": ["UTC", {"value": "Asia/Tokyo"}]}),
                None,
            ),
            (
                "StatusPage",
                json!({"subscriberTimezones": ["UTC", {"value": "Nope/Zone"}]}),
                Some("Nope/Zone"),
            ),
            // Its own hook does, in its own words.
            ("Runbook", json!({"scheduleTimezone": "Nope/Zone"}), None),
        ] {
            let answer = find_table(table)
                .zip(sent.as_object())
                .map(|(table, sent)| refuse_unknown_time_zones(table, sent));
            let said = answer.map(|answer| answer.err().map(|error| error.to_string()));
            let expected = unknown.map(|zone| {
                format!("\"{zone}\" is not a time zone. Use an IANA time zone, such as Europe/London or America/New_York.")
            });
            assert_eq!(said, Some(expected), "{table} {sent}");
        }
    }

    #[test]
    fn every_column_that_holds_a_zone_is_checked_somewhere() {
        let mut in_schema: Vec<(&str, &str)> = pg_tables()
            .iter()
            .flat_map(|table| {
                let columns = table.columns().iter().map(|column| column.name);
                columns.map(move |column| (table.table_name, column))
            })
            .filter(|(_, column)| {
                let column = column.to_lowercase();
                column.ends_with("timezone") || column.ends_with("timezones")
            })
            .collect();
        let mut checked = [ZONE_COLUMNS, CHECKED_BY_THEIR_HOOKS].concat();
        in_schema.sort_unstable();
        checked.sort_unstable();
        assert_eq!(in_schema, checked);
    }
}
