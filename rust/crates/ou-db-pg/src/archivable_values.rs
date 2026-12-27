//! The values records pick from that can be archived, as Node's
//! `Common/Utils/ArchivableValues.ts` says: a project's states, severities, monitor statuses,
//! labels, incident roles and postmortem and security case statuses and priorities. Archiving
//! retires a value without touching a record that has it. The values OneUptime itself moves
//! records into are never archived, and a project keeps at least one severity that is not.
//! No database here: `ou_model_hooks::archivable_value_guard` reads the rows around a change of
//! a value itself, and [`crate::archived_picks`] around a write of a record that picks one.

use ou_config::js;
use serde_json::{Map, Value};

/// A row OneUptime relies on, by the column that marks it (`ArchivableValueProtection`): a
/// row whose `column` holds `value` cannot be archived, for `reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchivableValueProtection {
    /// The boolean column.
    pub column: &'static str,
    /// The value that protects the row.
    pub value: bool,
    /// Why such a row can't be archived.
    pub reason: &'static str,
}

/// A kind of value that can be archived (`ArchivableValueDefinition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchivableValueDefinition {
    /// The values' table.
    pub table: &'static str,
    /// How a message names one value: "incident severity".
    pub singular: &'static str,
    /// And several.
    pub plural: &'static str,
    /// Where the values are managed, as the dashboard's menus name it.
    pub settings_path: &'static str,
    /// The rows that cannot be archived, and why.
    pub protections: &'static [ArchivableValueProtection],
    /// Set when a project keeps at least one value of this kind that is not archived: why.
    pub keeps_one_live_reason: Option<&'static str>,
}

/// The switch that archives a value (`ARCHIVED_COLUMN`).
pub const ARCHIVED_COLUMN: &str = "isArchived";

const fn protection(
    column: &'static str,
    value: bool,
    reason: &'static str,
) -> ArchivableValueProtection {
    ArchivableValueProtection {
        column,
        value,
        reason,
    }
}

/// The IncidentState values.
pub const INCIDENT_STATE: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "IncidentState",
    singular: "incident state",
    plural: "incident states",
    settings_path: "Incidents > Settings > States & Severities > Incident State",
    protections: &[
        protection(
            "isCreatedState",
            true,
            "New incidents start in this state, so it can't be archived.",
        ),
        protection(
            "isAcknowledgedState",
            true,
            "Acknowledging an incident moves it to this state, so it can't be archived.",
        ),
        protection(
            "isResolvedState",
            true,
            "Resolving an incident moves it to this state, so it can't be archived.",
        ),
    ],
    keeps_one_live_reason: None,
};

/// The IncidentSeverity values.
pub const INCIDENT_SEVERITY: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "IncidentSeverity",
    singular: "incident severity",
    plural: "incident severities",
    settings_path: "Incidents > Settings > States & Severities > Incident Severity",
    protections: &[],
    keeps_one_live_reason: Some(
        "Every new incident needs a severity, so keep at least one that is not archived.",
    ),
};

/// The AlertState values.
pub const ALERT_STATE: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "AlertState",
    singular: "alert state",
    plural: "alert states",
    settings_path: "Alerts > Settings > States & Severities > Alert State",
    protections: &[
        protection(
            "isCreatedState",
            true,
            "New alerts start in this state, so it can't be archived.",
        ),
        protection(
            "isAcknowledgedState",
            true,
            "Acknowledging an alert moves it to this state, so it can't be archived.",
        ),
        protection(
            "isResolvedState",
            true,
            "Resolving an alert moves it to this state, so it can't be archived.",
        ),
    ],
    keeps_one_live_reason: None,
};

/// The AlertSeverity values.
pub const ALERT_SEVERITY: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "AlertSeverity",
    singular: "alert severity",
    plural: "alert severities",
    settings_path: "Alerts > Settings > States & Severities > Alert Severity",
    protections: &[],
    keeps_one_live_reason: Some(
        "Every new alert needs a severity, so keep at least one that is not archived.",
    ),
};

/// The MonitorStatus values.
pub const MONITOR_STATUS: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "MonitorStatus",
    singular: "monitor status",
    plural: "monitor statuses",
    settings_path: "Monitors > Settings > Monitor Status",
    protections: &[
        protection(
            "isOperationalState",
            true,
            "New monitors start in this status, so it can't be archived.",
        ),
        protection(
            "isOfflineState",
            true,
            "OneUptime treats a monitor in this status as down, so it can't be archived.",
        ),
    ],
    keeps_one_live_reason: None,
};

/// The ScheduledMaintenanceState values.
pub const SCHEDULED_MAINTENANCE_STATE: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "ScheduledMaintenanceState",
    singular: "scheduled maintenance state",
    plural: "scheduled maintenance states",
    settings_path: "Scheduled Maintenance > Settings > Maintenance State",
    protections: &[
        protection(
            "isScheduledState",
            true,
            "New maintenance events start in this state, so it can't be archived.",
        ),
        protection(
            "isOngoingState",
            true,
            "An event moves to this state when its maintenance starts, so it can't be archived.",
        ),
        protection(
            "isEndedState",
            true,
            "An event moves to this state when its maintenance ends, so it can't be archived.",
        ),
        protection(
            "isResolvedState",
            true,
            "Completing an event moves it to this state, so it can't be archived.",
        ),
    ],
    keeps_one_live_reason: None,
};

/// The Label values.
pub const LABEL: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "Label",
    singular: "label",
    plural: "labels",
    settings_path: "Project Settings > Labels",
    protections: &[],
    keeps_one_live_reason: None,
};

/// The IncidentRole values.
pub const INCIDENT_ROLE: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "IncidentRole",
    singular: "incident role",
    plural: "incident roles",
    settings_path: "Incidents > Settings > Fields & Workflow > Incident Roles",
    protections: &[
        protection(
            "isPrimaryRole",
            true,
            "Every incident needs someone in charge, so this role can't be archived.",
        ),
        protection(
            "isDeleteable",
            false,
            "Every incident needs someone in charge, so this role can't be archived.",
        ),
    ],
    keeps_one_live_reason: None,
};

/// The IncidentPostmortemStatus values.
pub const INCIDENT_POSTMORTEM_STATUS: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "IncidentPostmortemStatus",
    singular: "postmortem status",
    plural: "postmortem statuses",
    settings_path: "Incidents > Settings > Templates & Notes > Postmortem Statuses",
    protections: &[
        protection(
            "isNotStartedStatus",
            true,
            "A new incident's postmortem starts in this status, so it can't be archived.",
        ),
        protection(
            "isDraftStatus",
            true,
            "Writing a postmortem moves it to this status, so it can't be archived.",
        ),
        protection(
            "isCompletedStatus",
            true,
            "Publishing a postmortem on a status page moves it to this status, so it can't be archived.",
        ),
    ],
    keeps_one_live_reason: None,
};

/// The SecurityCaseStatus values.
pub const SECURITY_CASE_STATUS: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "SecurityCaseStatus",
    singular: "security case status",
    plural: "security case statuses",
    settings_path: "Security Events > Settings > Case Statuses",
    protections: &[
        protection(
            "isNewStatus",
            true,
            "New cases start in this status, so it can't be archived.",
        ),
        protection(
            "isAcknowledgedStatus",
            true,
            "Reopening a case moves it to this status, so it can't be archived.",
        ),
        protection(
            "isContainedStatus",
            true,
            "The time to contain is measured to this status, so it can't be archived.",
        ),
        protection(
            "isClosedStatus",
            true,
            "Closing a case moves it to this status, so it can't be archived.",
        ),
    ],
    keeps_one_live_reason: None,
};

/// The SecurityCasePriority values.
pub const SECURITY_CASE_PRIORITY: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "SecurityCasePriority",
    singular: "security case priority",
    plural: "security case priorities",
    settings_path: "Security Events > Settings > Case Priorities",
    protections: &[
        protection(
            "isCriticalPriority",
            true,
            "Critical detections open their cases at this priority, so it can't be archived.",
        ),
        protection(
            "isHighPriority",
            true,
            "High detections open their cases at this priority, so it can't be archived.",
        ),
        protection(
            "isMediumPriority",
            true,
            "Medium detections and the cases people open start at this priority, so it can't be archived.",
        ),
        protection(
            "isLowPriority",
            true,
            "Low detections open their cases at this priority, so it can't be archived.",
        ),
        protection(
            "isInformationalPriority",
            true,
            "Informational detections open their cases at this priority, so it can't be archived.",
        ),
    ],
    keeps_one_live_reason: None,
};

/// On-call policies, archived like these values, under rules of their own: a record that has an
/// archived one keeps it, and it pages nobody. So nothing that is set up to page later may be
/// given one: a monitor's criteria, and the tables [`crate::archived_picks`] names.
pub static ON_CALL_POLICY: ArchivableValueDefinition = ArchivableValueDefinition {
    table: "OnCallDutyPolicy",
    singular: "on-call policy",
    plural: "on-call policies",
    settings_path: "On-Call > Advanced > Archived Policies",
    protections: &[],
    keeps_one_live_reason: None,
};

/// Node's `ARCHIVABLE_VALUES`, every kind by its table.
pub const ARCHIVABLE_VALUES: &[ArchivableValueDefinition] = &[
    INCIDENT_STATE,
    INCIDENT_SEVERITY,
    ALERT_STATE,
    ALERT_SEVERITY,
    MONITOR_STATUS,
    SCHEDULED_MAINTENANCE_STATE,
    LABEL,
    INCIDENT_ROLE,
    INCIDENT_POSTMORTEM_STATUS,
    SECURITY_CASE_STATUS,
    SECURITY_CASE_PRIORITY,
];

/// Node's `getArchivableValueByTableName`: the kind of value a table holds, if any.
pub fn archivable_value_of_table(table: &str) -> Option<&'static ArchivableValueDefinition> {
    ARCHIVABLE_VALUES
        .iter()
        .find(|definition| definition.table == table)
}

/// Node's `getArchivableValueProtectionColumns`: the columns a check of the protections
/// reads, each once.
pub fn protection_columns(definition: &ArchivableValueDefinition) -> Vec<&'static str> {
    let mut columns: Vec<&'static str> = Vec::new();
    for protection in definition.protections {
        if !columns.contains(&protection.column) {
            columns.push(protection.column);
        }
    }
    columns
}

/// Node's `isArchivedValue`: whether a row, or a write's data, is archived.
pub fn is_archived_value(row: &Map<String, Value>) -> bool {
    row.get(ARCHIVED_COLUMN) == Some(&Value::Bool(true))
}

/// Node's `getArchiveProtectionReason`: why this row can never be archived, or `None`. A row
/// read without a protection's column is not protected by it.
pub fn archive_protection_reason(
    definition: &ArchivableValueDefinition,
    row: &Map<String, Value>,
) -> Option<&'static str> {
    definition
        .protections
        .iter()
        .find(|protection| row.get(protection.column) == Some(&Value::Bool(protection.value)))
        .map(|protection| protection.reason)
}

/// The name a refusal gives a row: trimmed, when it has one.
pub fn trimmed_name(row: &Map<String, Value>) -> Option<&str> {
    match row.get("name") {
        Some(Value::String(name)) => Some(js::trim(name)).filter(|name| !name.is_empty()),
        _ => None,
    }
}

/// Node's `getArchiveRefusal`: why archiving `rows_to_archive` is refused - a protected row
/// among them, or, for a kind a project keeps one of, no live value left once they are - or
/// `None`. `live_ids` are the ids of the project's rows that are not archived now; `row_id`
/// reads a row's.
pub fn archive_refusal(
    definition: &ArchivableValueDefinition,
    rows_to_archive: &[Map<String, Value>],
    live_ids: &[String],
    row_id: impl Fn(&Map<String, Value>) -> String,
) -> Option<String> {
    for row in rows_to_archive {
        if let Some(reason) = archive_protection_reason(definition, row) {
            return Some(match trimmed_name(row) {
                Some(name) => format!("\"{name}\": {reason}"),
                None => reason.to_string(),
            });
        }
    }
    let reason = definition.keeps_one_live_reason?;
    let archiving: Vec<String> = rows_to_archive
        .iter()
        .map(|row| row_id(row).to_lowercase())
        .collect();
    let live_left = live_ids
        .iter()
        .any(|id| !archiving.contains(&id.to_lowercase()));
    (!live_left).then(|| reason.to_string())
}

/// Node's `getArchivedValueRefusalSentence`: why the archived values of one kind called `names`
/// can't be picked, and the two ways on.
pub fn archived_refusal(definition: &ArchivableValueDefinition, names: &[&str]) -> String {
    let mut quoted: Vec<String> = Vec::new();
    for name in names.iter().map(|name| js::trim(name)) {
        let name = format!("\"{name}\"");
        if name.len() > 2 && !quoted.contains(&name) {
            quoted.push(name);
        }
    }
    let ArchivableValueDefinition {
        singular,
        plural,
        settings_path,
        ..
    } = definition;
    let subject = match quoted.as_slice() {
        [] => format!("This {singular} is archived"),
        [name] => format!("{name} is an archived {singular}"),
        [first @ .., last] => {
            return format!(
                "{} and {last} are archived {plural} and can't be picked. Choose others, or unarchive them in {settings_path}.",
                first.join(", ")
            );
        }
    };
    format!("{subject} and can't be picked. Choose another, or unarchive it in {settings_path}.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn id_of(row: &Map<String, Value>) -> String {
        row.get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    #[test]
    fn every_kind_is_found_by_its_table() {
        assert_eq!(ARCHIVABLE_VALUES.len(), 11);
        assert_eq!(
            archivable_value_of_table("ScheduledMaintenanceState"),
            Some(&SCHEDULED_MAINTENANCE_STATE)
        );
        assert_eq!(archivable_value_of_table("Monitor"), None);
        assert_eq!(
            protection_columns(&SCHEDULED_MAINTENANCE_STATE),
            [
                "isScheduledState",
                "isOngoingState",
                "isEndedState",
                "isResolvedState"
            ]
        );
        assert!(protection_columns(&LABEL).is_empty());
        const TWICE: &[ArchivableValueProtection] = &[
            protection("isPrimaryRole", true, "a"),
            protection("isPrimaryRole", false, "b"),
        ];
        let twice = ArchivableValueDefinition {
            protections: TWICE,
            ..INCIDENT_ROLE
        };
        assert_eq!(protection_columns(&twice), ["isPrimaryRole"]);
        let made = protection("isPrimaryRole", true, "a");
        assert_eq!(
            (made.column, made.value, made.reason),
            ("isPrimaryRole", true, "a")
        );
    }

    #[test]
    fn a_refusal_names_each_value_once() {
        assert_eq!(
            archived_refusal(&INCIDENT_SEVERITY, &[" Critical "]),
            "\"Critical\" is an archived incident severity and can't be picked. Choose another, or unarchive it in Incidents > Settings > States & Severities > Incident Severity."
        );
        assert_eq!(
            archived_refusal(&LABEL, &["Old", "Beta", "Old", "Legacy"]),
            "\"Old\", \"Beta\" and \"Legacy\" are archived labels and can't be picked. Choose others, or unarchive them in Project Settings > Labels."
        );
        assert_eq!(
            archived_refusal(&LABEL, &["  "]),
            "This label is archived and can't be picked. Choose another, or unarchive it in Project Settings > Labels."
        );
    }

    #[test]
    fn a_protection_matches_only_a_value_the_row_holds() {
        assert_eq!(
            archive_protection_reason(
                &INCIDENT_ROLE,
                &row(json!({"isPrimaryRole": false, "isDeleteable": false}))
            ),
            Some("Every incident needs someone in charge, so this role can't be archived.")
        );
        assert_eq!(
            archive_protection_reason(
                &INCIDENT_ROLE,
                &row(json!({"isPrimaryRole": false, "isDeleteable": true}))
            ),
            None
        );
        assert_eq!(
            archive_protection_reason(&INCIDENT_ROLE, &row(json!({"name": "Scribe"}))),
            None
        );
        assert!(is_archived_value(&row(json!({"isArchived": true}))));
        assert!(!is_archived_value(&row(json!({"isArchived": "true"}))));
        assert_eq!(trimmed_name(&row(json!({"name": "  Done "}))), Some("Done"));
        assert_eq!(trimmed_name(&row(json!({"name": "  "}))), None);
        assert_eq!(trimmed_name(&row(json!({"name": 5}))), None);
    }

    #[test]
    fn archiving_is_refused_as_node_refuses_it() {
        assert_eq!(
            archive_refusal(
                &INCIDENT_STATE,
                &[
                    row(json!({"_id": "1", "name": "Investigating"})),
                    row(json!({"_id": "2", "name": "Resolved", "isResolvedState": true})),
                ],
                &[],
                id_of,
            ),
            Some(
                "\"Resolved\": Resolving an incident moves it to this state, so it can't be archived."
                    .to_string()
            )
        );
        assert_eq!(
            archive_refusal(
                &SCHEDULED_MAINTENANCE_STATE,
                &[row(json!({"_id": "1", "isOngoingState": true}))],
                &[],
                id_of,
            ),
            Some(
                "An event moves to this state when its maintenance starts, so it can't be archived."
                    .to_string()
            )
        );
        assert_eq!(
            archive_refusal(&INCIDENT_STATE, &[row(json!({"_id": "1"}))], &[], id_of),
            None
        );
        let severity = INCIDENT_SEVERITY;
        let reason = severity.keeps_one_live_reason.map(ToString::to_string);
        assert_eq!(
            archive_refusal(
                &severity,
                &[row(json!({"_id": "a"}))],
                &["A".to_string()],
                id_of
            ),
            reason
        );
        assert_eq!(
            archive_refusal(
                &severity,
                &[row(json!({"_id": "a"}))],
                &["a".to_string(), "b".to_string()],
                id_of,
            ),
            None
        );
    }
}
