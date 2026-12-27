//! What the order of a project's states, severities, monitor statuses, postmortem statuses and
//! security case statuses and priorities means, and what it has to keep, as Node's
//! `Common/Utils/StateOrder.ts` says it: the nine lists, the rows the rules read, the built-in
//! order a path keeps, the place a row created without one is given, and the words a change
//! that breaks the rules is refused with. No database here: `state_order_guard` reads the rows.
//!
//! Every one of these lists is drag-ordered (`ou_db_pg::list_order`): 1 is the top. Incident, alert and
//! scheduled maintenance states are a path a record only ever walks down, so their built-in
//! states keep their order, and a new state goes just above the state that closes the list.
//!
//! A list never loses its last row of a built-in kind, and a path has one of each.

use ou_db_pg::list_order::{self, ListOrderChange, ListOrderItem, SortOrder};
use serde_json::{Map, Value};

/// A built-in row of a list, by the switch that marks it (`StateListBuiltIn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateListBuiltIn {
    /// The boolean column that marks a row as this built-in.
    pub flag: &'static str,
    /// What the row is to OneUptime, for messages: "resolved state".
    pub role: &'static str,
}

/// One of the lists (`StateListDefinition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateListDefinition {
    /// The list's table (`StateListType`).
    pub table: &'static str,
    /// The number column that holds each row's place: 1 is the top.
    pub order_column: &'static str,
    /// What moves through the list, for messages: one of them.
    pub subject_singular: &'static str,
    /// And several.
    pub subject_plural: &'static str,
    /// The built-in rows, in the order a list that keeps it has to keep them in.
    pub built_ins: &'static [StateListBuiltIn],
    /// Whether the list is a path that its built-in rows are the points of: they stay in the
    /// order `built_ins` lists them in, and there is one of each. A monitor status is read by
    /// its own mark instead, so a project can have several operational and offline ones.
    pub keeps_built_in_order: bool,
    /// Where a row created without a place goes: just above the first row carrying this
    /// flag. Unset, it goes to the end of the list.
    pub insert_above_flag: Option<&'static str>,
    /// Why the built-in rows keep their order, as the start of a refusal; unset, that the
    /// subjects only ever move down the list.
    pub order_reason: Option<&'static str>,
}

const INCIDENT_AND_ALERT_STATE_BUILT_INS: &[StateListBuiltIn] = &[
    StateListBuiltIn {
        flag: "isCreatedState",
        role: "created state",
    },
    StateListBuiltIn {
        flag: "isAcknowledgedState",
        role: "acknowledged state",
    },
    StateListBuiltIn {
        flag: "isResolvedState",
        role: "resolved state",
    },
];

/// The IncidentState list.
pub const INCIDENT_STATE: StateListDefinition = StateListDefinition {
    table: "IncidentState",
    order_column: "order",
    subject_singular: "incident",
    subject_plural: "incidents",
    built_ins: INCIDENT_AND_ALERT_STATE_BUILT_INS,
    keeps_built_in_order: true,
    insert_above_flag: Some("isResolvedState"),
    order_reason: None,
};

/// The AlertState list.
pub const ALERT_STATE: StateListDefinition = StateListDefinition {
    table: "AlertState",
    order_column: "order",
    subject_singular: "alert",
    subject_plural: "alerts",
    built_ins: INCIDENT_AND_ALERT_STATE_BUILT_INS,
    keeps_built_in_order: true,
    insert_above_flag: Some("isResolvedState"),
    order_reason: None,
};

/// The ScheduledMaintenanceState list.
pub const SCHEDULED_MAINTENANCE_STATE: StateListDefinition = StateListDefinition {
    table: "ScheduledMaintenanceState",
    order_column: "order",
    subject_singular: "maintenance event",
    subject_plural: "maintenance events",
    built_ins: &[
        StateListBuiltIn {
            flag: "isScheduledState",
            role: "scheduled state",
        },
        StateListBuiltIn {
            flag: "isOngoingState",
            role: "ongoing state",
        },
        StateListBuiltIn {
            flag: "isEndedState",
            role: "ended state",
        },
        StateListBuiltIn {
            flag: "isResolvedState",
            role: "completed state",
        },
    ],
    keeps_built_in_order: true,
    insert_above_flag: Some("isResolvedState"),
    order_reason: None,
};

/// The MonitorStatus list.
pub const MONITOR_STATUS: StateListDefinition = StateListDefinition {
    table: "MonitorStatus",
    order_column: "priority",
    subject_singular: "monitor",
    subject_plural: "monitors",
    built_ins: &[
        StateListBuiltIn {
            flag: "isOperationalState",
            role: "operational status",
        },
        StateListBuiltIn {
            flag: "isOfflineState",
            role: "offline status",
        },
    ],
    keeps_built_in_order: false,
    insert_above_flag: Some("isOfflineState"),
    order_reason: None,
};

/// The IncidentSeverity list.
pub const INCIDENT_SEVERITY: StateListDefinition = StateListDefinition {
    table: "IncidentSeverity",
    order_column: "order",
    subject_singular: "incident",
    subject_plural: "incidents",
    built_ins: &[],
    keeps_built_in_order: false,
    insert_above_flag: None,
    order_reason: None,
};

/// The AlertSeverity list.
pub const ALERT_SEVERITY: StateListDefinition = StateListDefinition {
    table: "AlertSeverity",
    order_column: "order",
    subject_singular: "alert",
    subject_plural: "alerts",
    built_ins: &[],
    keeps_built_in_order: false,
    insert_above_flag: None,
    order_reason: None,
};

/// The IncidentPostmortemStatus list.
pub const INCIDENT_POSTMORTEM_STATUS: StateListDefinition = StateListDefinition {
    table: "IncidentPostmortemStatus",
    order_column: "order",
    subject_singular: "postmortem",
    subject_plural: "postmortems",
    built_ins: &[
        StateListBuiltIn {
            flag: "isNotStartedStatus",
            role: "not started status",
        },
        StateListBuiltIn {
            flag: "isDraftStatus",
            role: "draft status",
        },
        StateListBuiltIn {
            flag: "isCompletedStatus",
            role: "completed status",
        },
    ],
    keeps_built_in_order: true,
    insert_above_flag: Some("isCompletedStatus"),
    order_reason: Some("A postmortem is started, drafted and then completed"),
};

/// The SecurityCaseStatus list.
pub const SECURITY_CASE_STATUS: StateListDefinition = StateListDefinition {
    table: "SecurityCaseStatus",
    order_column: "order",
    subject_singular: "security case",
    subject_plural: "security cases",
    built_ins: &[
        StateListBuiltIn {
            flag: "isNewStatus",
            role: "new status",
        },
        StateListBuiltIn {
            flag: "isAcknowledgedStatus",
            role: "acknowledged status",
        },
        StateListBuiltIn {
            flag: "isContainedStatus",
            role: "contained status",
        },
        StateListBuiltIn {
            flag: "isClosedStatus",
            role: "closed status",
        },
    ],
    keeps_built_in_order: true,
    insert_above_flag: Some("isClosedStatus"),
    order_reason: Some("A case is opened, taken on, contained and then closed"),
};

/// The SecurityCasePriority list.
pub const SECURITY_CASE_PRIORITY: StateListDefinition = StateListDefinition {
    table: "SecurityCasePriority",
    order_column: "order",
    subject_singular: "security case",
    subject_plural: "security cases",
    built_ins: &[
        StateListBuiltIn {
            flag: "isCriticalPriority",
            role: "critical priority",
        },
        StateListBuiltIn {
            flag: "isHighPriority",
            role: "high priority",
        },
        StateListBuiltIn {
            flag: "isMediumPriority",
            role: "medium priority",
        },
        StateListBuiltIn {
            flag: "isLowPriority",
            role: "low priority",
        },
        StateListBuiltIn {
            flag: "isInformationalPriority",
            role: "informational priority",
        },
    ],
    keeps_built_in_order: true,
    insert_above_flag: None,
    order_reason: Some(
        "Priorities are ranked most urgent first, and detections open their cases at the built-in priority of their severity",
    ),
};

/// Node's `STATE_LISTS`, every list by its table.
pub const STATE_LISTS: &[StateListDefinition] = &[
    INCIDENT_STATE,
    ALERT_STATE,
    SCHEDULED_MAINTENANCE_STATE,
    MONITOR_STATUS,
    INCIDENT_SEVERITY,
    ALERT_SEVERITY,
    INCIDENT_POSTMORTEM_STATUS,
    SECURITY_CASE_STATUS,
    SECURITY_CASE_PRIORITY,
];

/// Node's `getStateListOfTable`: the list a table's records make up, if they are one.
pub fn state_list_of_table(table: &str) -> Option<&'static StateListDefinition> {
    STATE_LISTS
        .iter()
        .find(|definition| definition.table == table)
}

/// One row of a list, as the rules read it (`StateListRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct StateListRow {
    /// The row's id; empty for a row not saved yet.
    pub id: String,
    /// Its name; empty when it has none.
    pub name: String,
    /// Its place: 1 is the top. `None` when it has none.
    pub order: Option<f64>,
    /// When it was created, in milliseconds, when that can be read.
    pub created_at: Option<i64>,
    /// The built-in flags set on it, in the definition's order.
    pub flags: Vec<&'static str>,
}

impl StateListRow {
    /// Whether the row carries `flag`.
    pub fn has(&self, flag: &str) -> bool {
        self.flags.contains(&flag)
    }

    /// The row as its list's numbers read it.
    pub fn item(&self) -> ListOrderItem {
        ListOrderItem {
            id: self.id.clone(),
            value: self.order,
            created_at: self.created_at,
        }
    }
}

/// Node's `toStateListRow`: a row, or the data of a write, as the rules read it.
pub fn to_state_list_row(
    definition: &StateListDefinition,
    record: &Map<String, Value>,
) -> StateListRow {
    let text = |column: &str| match record.get(column) {
        Some(Value::String(text)) => Some(text.clone()),
        _ => None,
    };
    StateListRow {
        id: text("_id").or_else(|| text("id")).unwrap_or_default(),
        name: text("name").unwrap_or_default(),
        order: list_order::to_list_order_number(record.get(definition.order_column)),
        created_at: list_order::to_time(record.get("createdAt")),
        flags: definition
            .built_ins
            .iter()
            .filter(|built_in| record.get(built_in.flag) == Some(&Value::Bool(true)))
            .map(|built_in| built_in.flag)
            .collect(),
    }
}

/// Node's `sortStateListRows`: the rows, top of the list first.
pub fn sort_rows(rows: &[StateListRow]) -> Vec<StateListRow> {
    let mut sorted = rows.to_vec();
    sorted.sort_by(|a, b| list_order::compare_items(&a.item(), &b.item(), SortOrder::Ascending));
    sorted
}

/// Node's `getStateListBuiltInRows`, for one built-in: the first row from the top carrying
/// `flag` - "the" resolved state of a project is the first one in its order.
pub fn built_in_row(rows: &[StateListRow], flag: &str) -> Option<StateListRow> {
    sort_rows(rows).into_iter().find(|row| row.has(flag))
}

/// Node's `getStateListReachedBuiltIn`: how far down the path `row` sits - the flag of the last
/// built-in row it is at or below, by the comparison the server makes of their places - or
/// `None` above every built-in row, or without a place.
pub fn reached_built_in(
    definition: &StateListDefinition,
    rows: &[StateListRow],
    row: &StateListRow,
) -> Option<&'static str> {
    let order = row.order?;
    definition.built_ins.iter().rev().find_map(|built_in| {
        built_in_row(rows, built_in.flag)
            .and_then(|built_in_row| built_in_row.order)
            .filter(|&built_in_order| order >= built_in_order)
            .map(|_| built_in.flag)
    })
}

/// Two built-in rows of a path out of order (`StateListOrderViolation`).
#[derive(Debug, Clone, PartialEq)]
pub struct StateListOrderViolation {
    /// The built-in row that has to come first.
    pub earlier: StateListRow,
    /// What it is.
    pub earlier_built_in: StateListBuiltIn,
    /// The built-in row at or above it.
    pub later: StateListRow,
    /// What that one is.
    pub later_built_in: StateListBuiltIn,
}

/// Node's `getStateListOrderViolation`: two built-in rows of a path out of order, or `None`
/// when the list keeps its built-in order or has none to keep.
pub fn order_violation(
    definition: &StateListDefinition,
    rows: &[StateListRow],
) -> Option<StateListOrderViolation> {
    if !definition.keeps_built_in_order {
        return None;
    }
    let placed: Vec<(StateListBuiltIn, StateListRow, f64)> = definition
        .built_ins
        .iter()
        .filter_map(|built_in| {
            let row = built_in_row(rows, built_in.flag)?;
            let order = row.order?;
            Some((*built_in, row, order))
        })
        .collect();
    placed
        .iter()
        .enumerate()
        .find_map(|(at, (earlier_built_in, earlier, earlier_order))| {
            placed[at + 1..]
                .iter()
                // One row carrying both flags is the same point on the path twice.
                .find(|(_, later, later_order)| {
                    later.id != earlier.id && later_order <= earlier_order
                })
                .map(|(later_built_in, later, _)| StateListOrderViolation {
                    earlier: earlier.clone(),
                    earlier_built_in: *earlier_built_in,
                    later: later.clone(),
                    later_built_in: *later_built_in,
                })
        })
}

/// Node's `getStateListOrderViolationIntroduced`: the violation going from `before` to
/// `after` brings, or `None` - a list already out of order is not held to the rule, so it
/// can be put right one move at a time.
pub fn order_violation_introduced(
    definition: &StateListDefinition,
    before: &[StateListRow],
    after: &[StateListRow],
) -> Option<StateListOrderViolation> {
    if order_violation(definition, before).is_some() {
        return None;
    }
    order_violation(definition, after)
}

fn apply_changes(rows: &[StateListRow], changes: &[ListOrderChange]) -> Vec<StateListRow> {
    rows.iter()
        .map(|row| {
            let mut row = row.clone();
            if let Some(change) = changes.iter().rev().find(|change| change.id == row.id) {
                row.order = Some(change.value);
            }
            row
        })
        .collect()
}

/// Node's `getStateListRowsAfterMove`: the list once row `id` is given `requested`, as the
/// server writes it - beside any row holding the number, no other row moving; a cleared
/// number sends the row to the end.
pub fn rows_after_move(
    rows: &[StateListRow],
    id: &str,
    requested: Option<&Value>,
) -> Vec<StateListRow> {
    if !rows.iter().any(|row| row.id == id) {
        return rows.to_vec();
    }
    let value = list_order::to_list_order_number(requested).unwrap_or_else(|| {
        let siblings: Vec<ListOrderItem> = rows
            .iter()
            .filter(|row| row.id != id)
            .map(StateListRow::item)
            .collect();
        list_order::append_value(&siblings, SortOrder::Ascending)
    });
    apply_changes(
        rows,
        &[ListOrderChange {
            id: id.to_string(),
            value,
        }],
    )
}

/// Node's `getStateListRowsAfterRenumbering`: the list once a move gives the rows in
/// `changed` (id, number) their new numbers.
pub fn rows_after_renumbering(
    rows: &[StateListRow],
    changed: &[(String, f64)],
) -> Vec<StateListRow> {
    rows.iter()
        .map(|row| {
            let mut row = row.clone();
            let id = row.id.to_lowercase();
            if let Some((_, order)) = changed
                .iter()
                .rev()
                .find(|(changed_id, _)| changed_id.to_lowercase() == id)
            {
                row.order = Some(*order);
            }
            row
        })
        .collect()
}

/// Node's `getStateListRowsAfterCreate`: the list once `new_row` is created in it - at the end
/// without a number; at its number beside any row holding it; or, `makes_room` for a place
/// the server picked, at that number with the rows from there down stepping down one.
pub fn rows_after_create(
    rows: &[StateListRow],
    new_row: &StateListRow,
    makes_room: bool,
) -> Vec<StateListRow> {
    let items: Vec<ListOrderItem> = rows.iter().map(StateListRow::item).collect();
    let mut new_row = new_row.clone();
    let mut after = match new_row.order {
        None => {
            new_row.order = Some(list_order::append_value(&items, SortOrder::Ascending));
            rows.to_vec()
        }
        Some(_) if !makes_room => rows.to_vec(),
        Some(order) => apply_changes(
            rows,
            &list_order::collision_changes(
                &items,
                &new_row.id,
                None,
                Some(order),
                SortOrder::Ascending,
            ),
        ),
    };
    after.push(new_row);
    after
}

/// Node's `getStateListInsertValue`: the number a row created without a place is given - that
/// of the first row carrying the definition's `insert_above_flag` - or `None` for the end.
pub fn insert_value(definition: &StateListDefinition, rows: &[StateListRow]) -> Option<f64> {
    built_in_row(rows, definition.insert_above_flag?)?.order
}

/// A row of a list that has the mark of a built-in kind.
#[derive(Debug, Clone, PartialEq)]
pub struct StateListBuiltInRow {
    /// The row.
    pub row: StateListRow,
    /// What it is.
    pub built_in: StateListBuiltIn,
}

/// The first row, from the top, that is the last of a built-in kind: the list has none of the
/// kind once `before` is `after`, whether the row is deleted or loses its mark.
pub fn last_of_a_kind(
    definition: &StateListDefinition,
    before: &[StateListRow],
    after: &[StateListRow],
) -> Option<StateListBuiltInRow> {
    sort_rows(before).into_iter().find_map(|row| {
        let built_in = definition.built_ins.iter().find(|built_in| {
            row.has(built_in.flag) && !after.iter().any(|left| left.has(built_in.flag))
        })?;
        Some(StateListBuiltInRow {
            built_in: *built_in,
            row,
        })
    })
}

/// The row that has the mark of a built-in kind, when going from `before` to `after` marks
/// another row of the path as well. A path that has two of a kind already is refused only that:
/// marking one more.
pub fn second_of_a_kind(
    definition: &StateListDefinition,
    before: &[StateListRow],
    after: &[StateListRow],
) -> Option<StateListBuiltInRow> {
    if !definition.keeps_built_in_order {
        return None;
    }
    definition.built_ins.iter().find_map(|built_in| {
        let had_mark = |row: &StateListRow| {
            before
                .iter()
                .any(|was| was.id == row.id && was.has(built_in.flag))
        };
        let (marked, newly_marked): (Vec<StateListRow>, Vec<StateListRow>) = sort_rows(after)
            .into_iter()
            .filter(|row| row.has(built_in.flag))
            .partition(had_mark);
        let is_second = !newly_marked.is_empty() && marked.len() + newly_marked.len() > 1;
        let first = marked.into_iter().chain(newly_marked).next();
        first.filter(|_| is_second).map(|row| StateListBuiltInRow {
            row,
            built_in: *built_in,
        })
    })
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn quoted(row: &StateListRow) -> String {
    if row.name.is_empty() {
        "it".to_string()
    } else {
        format!("\"{}\"", row.name)
    }
}

/// Node's `getStateListOrderViolationMessage`: why a change that breaks the built-in order is
/// refused.
pub fn order_violation_message(
    definition: &StateListDefinition,
    violation: &StateListOrderViolation,
) -> String {
    let reason = definition.order_reason.map_or_else(
        || {
            format!(
                "{} only ever move down this list",
                capitalize(definition.subject_plural)
            )
        },
        ToString::to_string,
    );
    format!(
        "{reason}, so the {} ({}) has to stay below the {} ({}).",
        violation.later_built_in.role,
        quoted(&violation.later),
        violation.earlier_built_in.role,
        quoted(&violation.earlier),
    )
}

impl StateListBuiltInRow {
    /// What the row is to its project, as the start of a refusal.
    fn described(&self) -> String {
        let role = self.built_in.role;
        let name = if self.row.name.is_empty() {
            let kind = role.rsplit(' ').next().unwrap_or_default();
            format!("This {kind}")
        } else {
            format!("\"{}\"", self.row.name)
        };
        format!("{name} is the {role} of this project")
    }
}

/// Node's `getStateListDeleteRefusalMessage`: why deleting the last row of a built-in kind is
/// refused.
pub fn delete_refusal_message(
    definition: &StateListDefinition,
    last: &StateListBuiltInRow,
) -> String {
    format!(
        "{}, and {} need one. It can be renamed, but not deleted.",
        last.described(),
        definition.subject_plural,
    )
}

/// Why taking the mark off the last row of a built-in kind is refused.
pub fn unmark_refusal_message(
    definition: &StateListDefinition,
    last: &StateListBuiltInRow,
) -> String {
    format!(
        "{}, and {} need one. It can be renamed, but it stays the {}.",
        last.described(),
        definition.subject_plural,
        last.built_in.role,
    )
}

/// Why marking a second row of a built-in kind is refused, by the one that has the mark.
pub fn second_refusal_message(marked: &StateListBuiltInRow) -> String {
    format!(
        "{}, and a project has only one. Rename that one instead of adding another.",
        marked.described(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A row named `name` at `order` carrying `flags`, its id `name`.
    fn row(name: &str, order: Option<f64>, flags: &[&'static str]) -> StateListRow {
        StateListRow {
            id: name.to_lowercase(),
            name: name.to_string(),
            order,
            created_at: None,
            flags: flags.to_vec(),
        }
    }

    fn maintenance_states() -> Vec<StateListRow> {
        vec![
            row("Scheduled", Some(1.0), &["isScheduledState"]),
            row("Ongoing", Some(2.0), &["isOngoingState"]),
            row("Ended", Some(3.0), &["isEndedState"]),
            row("Completed", Some(4.0), &["isResolvedState"]),
        ]
    }

    #[test]
    fn every_list_is_found_by_its_table() {
        let tables: Vec<&str> = STATE_LISTS.iter().map(|list| list.table).collect();
        assert_eq!(
            tables,
            [
                "IncidentState",
                "AlertState",
                "ScheduledMaintenanceState",
                "MonitorStatus",
                "IncidentSeverity",
                "AlertSeverity",
                "IncidentPostmortemStatus",
                "SecurityCaseStatus",
                "SecurityCasePriority",
            ]
        );
        assert_eq!(
            state_list_of_table("ScheduledMaintenanceState"),
            Some(&SCHEDULED_MAINTENANCE_STATE)
        );
        assert_eq!(state_list_of_table("Incident"), None);
        assert_eq!(MONITOR_STATUS.order_column, "priority");
        let keeps_order = [&SCHEDULED_MAINTENANCE_STATE, &MONITOR_STATUS]
            .map(|definition| definition.keeps_built_in_order);
        assert_eq!(keeps_order, [true, false]);
    }

    #[test]
    fn a_row_is_read_with_its_id_name_place_age_and_flags() {
        let record = json!({
            "_id": "a1",
            "name": "Verifying",
            "order": "3",
            "createdAt": "2026-01-01T00:00:00+00:00",
            "isOngoingState": true,
            "isEndedState": "true",
            "isResolvedState": false,
        });
        let read = to_state_list_row(
            &SCHEDULED_MAINTENANCE_STATE,
            &record.as_object().cloned().unwrap_or_default(),
        );
        assert_eq!(
            read,
            StateListRow {
                id: "a1".to_string(),
                name: "Verifying".to_string(),
                order: Some(3.0),
                created_at: Some(1_767_225_600_000),
                flags: vec!["isOngoingState"],
            }
        );
        let by_id = to_state_list_row(
            &SCHEDULED_MAINTENANCE_STATE,
            &Map::from_iter([
                ("id".to_string(), json!("b2")),
                ("name".to_string(), json!(7)),
            ]),
        );
        assert_eq!(
            (by_id.id.as_str(), by_id.name.as_str(), by_id.order),
            ("b2", "", None)
        );
        assert_eq!(to_state_list_row(&MONITOR_STATUS, &Map::new()).id, "");
    }

    #[test]
    fn the_built_in_row_is_the_first_from_the_top() {
        let mut rows = maintenance_states();
        rows.push(row("Done", Some(0.5), &["isResolvedState"]));
        let sorted: Vec<String> = sort_rows(&rows).into_iter().map(|row| row.name).collect();
        assert_eq!(
            sorted,
            ["Done", "Scheduled", "Ongoing", "Ended", "Completed"]
        );
        assert_eq!(
            built_in_row(&rows, "isResolvedState").map(|row| row.name),
            Some("Done".to_string())
        );
        assert_eq!(built_in_row(&rows, "isCreatedState"), None);
    }

    #[test]
    fn a_row_reaches_the_last_built_in_it_sits_at_or_below() {
        let mut rows = maintenance_states();
        rows.push(row("Verifying", Some(2.5), &[]));
        rows.push(row("Confirmed", Some(0.5), &[]));
        let reached = |name: &str| {
            let row = rows.iter().find(|row| row.name == name).cloned();
            row.and_then(|row| reached_built_in(&SCHEDULED_MAINTENANCE_STATE, &rows, &row))
        };
        assert_eq!(reached("Verifying"), Some("isOngoingState"));
        assert_eq!(reached("Completed"), Some("isResolvedState"));
        assert_eq!(reached("Confirmed"), None);
        let unplaced = row("Somewhere", None, &[]);
        assert_eq!(
            reached_built_in(&SCHEDULED_MAINTENANCE_STATE, &rows, &unplaced),
            None
        );
    }

    #[test]
    fn the_maintenance_path_keeps_its_built_in_order() {
        assert_eq!(
            order_violation(&SCHEDULED_MAINTENANCE_STATE, &maintenance_states()),
            None
        );
        let rows = [
            row("Ongoing", Some(1.0), &["isOngoingState"]),
            row("Scheduled", Some(2.0), &["isScheduledState"]),
        ];
        let violation = order_violation(&SCHEDULED_MAINTENANCE_STATE, &rows);
        assert_eq!(
            violation
                .as_ref()
                .map(|violation| order_violation_message(&SCHEDULED_MAINTENANCE_STATE, violation)),
            Some(
                "Maintenance events only ever move down this list, so the ongoing state (\"Ongoing\") has to stay below the scheduled state (\"Scheduled\").".to_string()
            )
        );
        // A list with no path to keep, one row carrying two flags, and a row with no place.
        let offline_first = [
            row("Offline", Some(1.0), &["isOfflineState"]),
            row("Operational", Some(2.0), &["isOperationalState"]),
        ];
        assert_eq!(order_violation(&MONITOR_STATUS, &offline_first), None);
        let both = [row(
            "Both",
            Some(1.0),
            &["isScheduledState", "isOngoingState"],
        )];
        assert_eq!(order_violation(&SCHEDULED_MAINTENANCE_STATE, &both), None);
        let unplaced = [
            row("Scheduled", Some(2.0), &["isScheduledState"]),
            row("Ongoing", None, &["isOngoingState"]),
        ];
        assert_eq!(
            order_violation(&SCHEDULED_MAINTENANCE_STATE, &unplaced),
            None
        );
    }

    #[test]
    fn only_a_violation_a_change_brings_is_held_against_it() {
        let out_of_order = [
            row("Ongoing", Some(1.0), &["isOngoingState"]),
            row("Scheduled", Some(2.0), &["isScheduledState"]),
        ];
        assert_eq!(
            order_violation_introduced(&SCHEDULED_MAINTENANCE_STATE, &out_of_order, &out_of_order),
            None
        );
        let after = rows_after_move(&maintenance_states(), "completed", Some(&json!(1)));
        let violation =
            order_violation_introduced(&SCHEDULED_MAINTENANCE_STATE, &maintenance_states(), &after);
        assert_eq!(
            violation.map(|violation| (violation.earlier.name, violation.later.name)),
            Some(("Scheduled".to_string(), "Completed".to_string()))
        );
    }

    #[test]
    fn a_move_places_its_own_row_and_moves_no_other() {
        let rows = maintenance_states();
        assert_eq!(rows_after_move(&rows, "nobody", Some(&json!(1))), rows);
        let cleared = rows_after_move(&rows, "scheduled", Some(&Value::Null));
        assert_eq!(cleared[0].order, Some(5.0));
        let moved = rows_after_move(&rows, "ended", Some(&json!("2")));
        let orders: Vec<Option<f64>> = moved.iter().map(|row| row.order).collect();
        assert_eq!(orders, [Some(1.0), Some(2.0), Some(2.0), Some(4.0)]);
        let renumbered = rows_after_renumbering(
            &rows,
            &[("ONGOING".to_string(), 3.0), ("ended".to_string(), 2.0)],
        );
        let orders: Vec<Option<f64>> = renumbered.iter().map(|row| row.order).collect();
        assert_eq!(orders, [Some(1.0), Some(3.0), Some(2.0), Some(4.0)]);
    }

    #[test]
    fn a_created_row_goes_last_beside_its_number_or_where_the_server_made_room() {
        let rows = maintenance_states();
        let last = rows_after_create(&rows, &row("New", None, &[]), false);
        assert_eq!(last.last().map(|row| row.order), Some(Some(5.0)));
        let beside = rows_after_create(&rows, &row("New", Some(4.0), &[]), false);
        assert_eq!(beside[3].order, Some(4.0));
        let placed = rows_after_create(&rows, &row("New", Some(4.0), &[]), true);
        let orders: Vec<Option<f64>> = placed.iter().map(|row| row.order).collect();
        assert_eq!(
            orders,
            [Some(1.0), Some(2.0), Some(3.0), Some(5.0), Some(4.0)]
        );
    }

    #[test]
    fn a_new_state_goes_just_above_the_completed_state() {
        assert_eq!(
            insert_value(&SCHEDULED_MAINTENANCE_STATE, &maintenance_states()),
            Some(4.0)
        );
        assert_eq!(
            insert_value(&SCHEDULED_MAINTENANCE_STATE, &maintenance_states()[..3]),
            None
        );
        assert_eq!(
            insert_value(&INCIDENT_SEVERITY, &maintenance_states()),
            None
        );
    }

    /// `rows` once the row named `name` has the marks `flags` and no others.
    fn marked(rows: &[StateListRow], name: &str, flags: &[&'static str]) -> Vec<StateListRow> {
        let mut rows = rows.to_vec();
        for row in rows.iter_mut().filter(|row| row.name == name) {
            row.flags = flags.to_vec();
        }
        rows
    }

    fn named(found: Option<StateListBuiltInRow>) -> Option<(String, &'static str)> {
        found.map(|found| (found.row.name, found.built_in.flag))
    }

    #[test]
    fn the_last_row_of_a_built_in_kind_is_neither_deleted_nor_unmarked() {
        let definition = &SCHEDULED_MAINTENANCE_STATE;
        let mut rows = maintenance_states();
        let last = last_of_a_kind(definition, &rows, &rows[..3]);
        let unmarked = marked(&rows, "Completed", &[]);
        assert_eq!(last, last_of_a_kind(definition, &rows, &unmarked));
        assert_eq!(
            last.map(|last| [
                delete_refusal_message(definition, &last),
                unmark_refusal_message(definition, &last)
            ]),
            Some([
                "\"Completed\" is the completed state of this project, and maintenance events need one. It can be renamed, but not deleted.".to_string(),
                "\"Completed\" is the completed state of this project, and maintenance events need one. It can be renamed, but it stays the completed state.".to_string(),
            ])
        );
        assert_eq!(last_of_a_kind(definition, &rows, &rows), None);

        // One of two can go, and never both.
        rows.push(row("Closed", Some(5.0), &["isResolvedState"]));
        for name in ["Completed", "Closed"] {
            let after = marked(&rows, name, &[]);
            assert_eq!(last_of_a_kind(definition, &rows, &after), None, "{name}");
        }
        let neither = marked(&marked(&rows, "Completed", &[]), "Closed", &[]);
        assert_eq!(
            named(last_of_a_kind(definition, &rows, &neither)),
            Some(("Completed".to_string(), "isResolvedState"))
        );
        // A list without the kind has none to lose.
        assert_eq!(last_of_a_kind(definition, &neither, &neither), None);

        let nameless = StateListBuiltInRow {
            row: row("", Some(3.0), &["isResolvedState"]),
            built_in: INCIDENT_STATE.built_ins[2],
        };
        assert_eq!(
            delete_refusal_message(&INCIDENT_STATE, &nameless),
            "This state is the resolved state of this project, and incidents need one. It can be renamed, but not deleted."
        );
    }

    #[test]
    fn a_path_is_given_no_second_row_of_a_built_in_kind() {
        let definition = &SCHEDULED_MAINTENANCE_STATE;
        let completed = || Some(("Completed".to_string(), "isResolvedState"));
        let mut rows = maintenance_states();
        rows.push(row("Verifying", Some(3.5), &[]));

        // Neither another row of the list nor a new one, wherever it goes.
        let second = marked(&rows, "Verifying", &["isResolvedState"]);
        let refused = second_of_a_kind(definition, &rows, &second);
        assert_eq!(
            refused.as_ref().map(second_refusal_message),
            Some("\"Completed\" is the completed state of this project, and a project has only one. Rename that one instead of adding another.".to_string())
        );
        for order in [None, Some(0.5), Some(9.0)] {
            let new_row = row("Done", order, &["isResolvedState"]);
            let after = rows_after_create(&rows, &new_row, false);
            let refused = second_of_a_kind(definition, &rows, &after);
            assert_eq!(named(refused), completed(), "{order:?}");
        }

        // The marks a list has are no reason, whether it has one of the kind or two.
        for list in [&rows, &second] {
            let moved = rows_after_move(list, "verifying", Some(&json!(6)));
            assert_eq!(second_of_a_kind(definition, list, &moved), None);
        }
        let one_of_two = marked(&second, "Completed", &[]);
        assert_eq!(second_of_a_kind(definition, &second, &one_of_two), None);
        let third = marked(&second, "Ended", &["isEndedState", "isResolvedState"]);
        assert_eq!(
            named(second_of_a_kind(definition, &second, &third)),
            Some(("Verifying".to_string(), "isResolvedState"))
        );

        // A path that has none of the kind takes one, and not two at once.
        let none = marked(&rows, "Completed", &[]);
        assert_eq!(second_of_a_kind(definition, &none, &rows), None);
        assert_eq!(
            named(second_of_a_kind(definition, &none, &second)),
            Some(("Verifying".to_string(), "isResolvedState"))
        );
    }

    #[test]
    fn a_project_keeps_an_operational_status_and_can_have_several() {
        let rows = [
            row("Operational", Some(1.0), &["isOperationalState"]),
            row("Reachable", Some(2.0), &[]),
            row("Offline", Some(3.0), &["isOfflineState"]),
        ];
        let several = marked(&rows, "Reachable", &["isOperationalState"]);
        assert_eq!(second_of_a_kind(&MONITOR_STATUS, &rows, &several), None);
        let none = marked(&rows, "Operational", &[]);
        assert_eq!(
            named(last_of_a_kind(&MONITOR_STATUS, &rows, &none)),
            Some(("Operational".to_string(), "isOperationalState"))
        );
    }

    #[test]
    fn a_refusal_names_a_row_without_a_name_as_it() {
        let violation = StateListOrderViolation {
            earlier: row("", Some(2.0), &["isScheduledState"]),
            earlier_built_in: SCHEDULED_MAINTENANCE_STATE.built_ins[0],
            later: row("", Some(1.0), &["isOngoingState"]),
            later_built_in: SCHEDULED_MAINTENANCE_STATE.built_ins[1],
        };
        assert_eq!(
            order_violation_message(&INCIDENT_POSTMORTEM_STATUS, &violation),
            "A postmortem is started, drafted and then completed, so the ongoing state (it) has to stay below the scheduled state (it)."
        );
        assert_eq!(capitalize(""), "");
    }
}
