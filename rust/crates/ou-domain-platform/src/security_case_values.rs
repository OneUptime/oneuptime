//! A project's security case priorities and statuses, read once for what one job does with them
//! (Node's `SecurityCaseValues.getForProject`), and the rules Node reads off them: where each
//! sits in its drag-ordered list (`StateOrder`), which priority is the built-in one of a level
//! (`SecurityCasePriorities`), what a status counts as (`SecurityCaseStatuses`), and the
//! priority a person hears about new cases at (`SecurityCaseNotificationPriority`).
//!
//! A list is read as Node's `StateOrder` reads it: by each row's place (`order`), then when it
//! was made, then its id; a row's built-in flags say which built-in it is, and the first row
//! from the top that carries a flag stands for it.

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The most rows of each list read for a project.
const LIMIT_PER_PROJECT: i64 = 10_000;

/// The longest response target a priority takes: a year (`MAX_SECURITY_CASE_TARGET_IN_MINUTES`).
pub(crate) const MAX_TARGET_IN_MINUTES: i64 = 365 * 24 * 60;

/// `isNewStatus`.
pub(crate) const NEW_STATUS: &str = "isNewStatus";
/// `isAcknowledgedStatus`.
pub(crate) const ACKNOWLEDGED_STATUS: &str = "isAcknowledgedStatus";
/// `isContainedStatus`.
pub(crate) const CONTAINED_STATUS: &str = "isContainedStatus";
/// `isClosedStatus`.
pub(crate) const CLOSED_STATUS: &str = "isClosedStatus";

/// The statuses' built-in flags, in the order a case walks them.
pub(crate) const STATUS_FLAGS: [&str; 4] = [
    NEW_STATUS,
    ACKNOWLEDGED_STATUS,
    CONTAINED_STATUS,
    CLOSED_STATUS,
];

/// `isCriticalPriority`.
pub(crate) const CRITICAL_PRIORITY: &str = "isCriticalPriority";
/// `isHighPriority`.
pub(crate) const HIGH_PRIORITY: &str = "isHighPriority";
/// `isMediumPriority`.
pub(crate) const MEDIUM_PRIORITY: &str = "isMediumPriority";
/// `isLowPriority`.
pub(crate) const LOW_PRIORITY: &str = "isLowPriority";
/// `isInformationalPriority`.
pub(crate) const INFORMATIONAL_PRIORITY: &str = "isInformationalPriority";

/// The priorities' built-in flags, most urgent first.
pub(crate) const PRIORITY_FLAGS: [&str; 5] = [
    CRITICAL_PRIORITY,
    HIGH_PRIORITY,
    MEDIUM_PRIORITY,
    LOW_PRIORITY,
    INFORMATIONAL_PRIORITY,
];

/// A row of a project's case priorities or statuses, as Node's `StateOrder` reads it, with
/// what the server's messages and targets read of it.
#[derive(Debug, Clone, PartialEq)]
pub struct StateRow {
    /// Its id.
    pub id: Uuid,
    /// Its name, as the project gives it.
    pub name: String,
    pub(crate) color: Option<String>,
    pub(crate) order: Option<f64>,
    pub(crate) created_at: Option<DateTime<Utc>>,
    pub(crate) flags: Vec<&'static str>,
    pub(crate) is_archived: bool,
    /// A priority's acknowledge target, in minutes, as it holds it.
    pub(crate) acknowledge_within_in_minutes: Option<i64>,
    /// A priority's contain target, in minutes, as it holds it.
    pub(crate) contain_within_in_minutes: Option<i64>,
}

impl StateRow {
    /// A row of `id` at `order` carrying `flags`, with nothing else said of it.
    #[cfg(test)]
    pub(crate) fn at(order: f64, flags: &[&'static str]) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: String::new(),
            color: None,
            order: Some(order),
            created_at: None,
            flags: flags.to_vec(),
            is_archived: false,
            acknowledge_within_in_minutes: None,
            contain_within_in_minutes: None,
        }
    }
}

/// The rows, top of the list first (`sortStateListRows`).
pub(crate) fn sorted(rows: &[StateRow]) -> Vec<StateRow> {
    let mut rows = rows.to_vec();
    rows.sort_by(|a, b| {
        let order = |row: &StateRow| row.order.unwrap_or(f64::INFINITY);
        order(a)
            .partial_cmp(&order(b))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.cmp(&b.id))
    });
    rows
}

/// The first row, in order, of each built-in flag (`getStateListBuiltInRows`).
pub(crate) fn built_in_rows(
    rows: &[StateRow],
    flags: &[&'static str],
) -> BTreeMap<&'static str, StateRow> {
    let mut built_in = BTreeMap::new();
    for row in sorted(rows) {
        for flag in flags {
            if row.flags.contains(flag) && !built_in.contains_key(flag) {
                built_in.insert(*flag, row.clone());
            }
        }
    }
    built_in
}

/// How a person's choice of the priority they hear about new cases at reads
/// (`SecurityCaseNotificationChoiceKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotificationChoiceKind {
    /// The most urgent priority: "Critical only".
    Only,
    /// Any priority between: "High and above".
    AndAbove,
    /// The least urgent: every case.
    Every,
}

/// A person's choice: its priority's name, and how it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotificationChoice {
    pub(crate) name: String,
    pub(crate) kind: NotificationChoiceKind,
}

impl NotificationChoice {
    /// The choice in English: "Critical only", "High and above", "Every case"
    /// (`describeSecurityCaseNotificationChoice`).
    pub(crate) fn describe(&self) -> String {
        match self.kind {
            NotificationChoiceKind::Only => format!("{} only", self.name),
            NotificationChoiceKind::AndAbove => format!("{} and above", self.name),
            NotificationChoiceKind::Every => "Every case".to_string(),
        }
    }
}

/// A project's case priorities and statuses (`ProjectSecurityCaseValues`).
#[derive(Debug, Clone, Default)]
pub struct CaseValues {
    pub(crate) priorities: Vec<StateRow>,
    pub(crate) statuses: Vec<StateRow>,
}

/// A target as a priority may hold it: a whole number of minutes from 1 to a year; anything
/// else is no target (`readTargetMinutes`).
pub(crate) fn read_target_minutes(value: Option<i64>) -> Option<i64> {
    value.filter(|minutes| (1..=MAX_TARGET_IN_MINUTES).contains(minutes))
}

/// What moving a case from one status to another records on it (`SecurityCaseStatusChange`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusChange {
    /// The new status counts as acknowledged or further (including closing straight from New).
    pub acknowledges: bool,
    /// The new status counts as contained (closing is NOT containing).
    pub contains: bool,
    /// The case moves from open to closed.
    pub closes: bool,
    /// The case moves from closed to open.
    pub reopens: bool,
}

impl CaseValues {
    /// The project's priorities and statuses, as `getProjectPriorities` and
    /// `getProjectStatuses` read them.
    pub async fn read(pool: &PgPool, project_id: Uuid) -> Result<Self, String> {
        let read = |table_name: &'static str, flags: &'static [&'static str], has_targets: bool| async move {
            let columns: Vec<String> = flags.iter().map(|f| format!(r#""{f}""#)).collect();
            let targets = if has_targets {
                r#", "acknowledgeWithinInMinutes"::bigint AS "acknowledgeWithinInMinutes",
                   "containWithinInMinutes"::bigint AS "containWithinInMinutes""#
            } else {
                ""
            };
            let sql = format!(
                r#"SELECT "_id", "name", "color", "order"::float8 AS "order", "createdAt",
                          "isArchived", {}{targets}
                   FROM "{table_name}"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                   ORDER BY "order" ASC
                   LIMIT {LIMIT_PER_PROJECT}"#,
                columns.join(", ")
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project_id)
                .fetch_all(pool)
                .await
                .map_err(|e| format!("{table_name} could not be read: {e}"))?;
            Ok::<Vec<StateRow>, String>(
                rows.iter()
                    .filter_map(|row| {
                        let id: Uuid = row.try_get("_id").ok()?;
                        let flags_held = flags
                            .iter()
                            .copied()
                            .filter(|flag| {
                                row.try_get::<Option<bool>, _>(*flag)
                                    .ok()
                                    .flatten()
                                    .unwrap_or(false)
                            })
                            .collect();
                        let minutes = |column: &str| {
                            if has_targets {
                                row.try_get::<Option<i64>, _>(column).ok().flatten()
                            } else {
                                None
                            }
                        };
                        Some(StateRow {
                            id,
                            name: row
                                .try_get::<Option<String>, _>("name")
                                .ok()
                                .flatten()
                                .unwrap_or_default(),
                            color: row.try_get::<Option<String>, _>("color").ok().flatten(),
                            order: row.try_get::<Option<f64>, _>("order").ok().flatten(),
                            created_at: row.try_get("createdAt").ok().flatten(),
                            flags: flags_held,
                            is_archived: row
                                .try_get::<Option<bool>, _>("isArchived")
                                .ok()
                                .flatten()
                                .unwrap_or(false),
                            acknowledge_within_in_minutes: minutes("acknowledgeWithinInMinutes"),
                            contain_within_in_minutes: minutes("containWithinInMinutes"),
                        })
                    })
                    .collect(),
            )
        };
        Ok(Self {
            priorities: read("SecurityCasePriority", &PRIORITY_FLAGS, true).await?,
            statuses: read("SecurityCaseStatus", &STATUS_FLAGS, false).await?,
        })
    }

    // ---------- Priorities (`SecurityCasePriorities`) ----------

    /// The priority `id` names, among the project's (`find`).
    pub fn priority(&self, id: Option<Uuid>) -> Option<&StateRow> {
        let id = id?;
        self.priorities.iter().find(|row| row.id == id)
    }

    /// The built-in priority flag of `id`, or `None` for a custom or unknown priority
    /// (`SecurityCasePriorities.getLevel`).
    pub(crate) fn priority_level(&self, id: Option<Uuid>) -> Option<&'static str> {
        let row = self.priority(id)?;
        PRIORITY_FLAGS
            .iter()
            .copied()
            .find(|flag| row.flags.contains(flag))
    }

    /// The built-in priority of a level: the first from the top that carries its flag
    /// (`getPriorityOfLevel`).
    pub(crate) fn priority_of_level(&self, flag: &'static str) -> Option<StateRow> {
        built_in_rows(&self.priorities, &PRIORITY_FLAGS).remove(flag)
    }

    /// The priority a detection of `severity` opens (or raises) its case to
    /// (`getPriorityForSeverity`).
    pub(crate) fn priority_for_severity(&self, severity: &str) -> Option<Uuid> {
        use crate::security_signals::{
            SEVERITY_CRITICAL, SEVERITY_FATAL, SEVERITY_HIGH, SEVERITY_INFORMATIONAL, SEVERITY_LOW,
        };
        let flag = match severity {
            SEVERITY_FATAL | SEVERITY_CRITICAL => CRITICAL_PRIORITY,
            SEVERITY_HIGH => HIGH_PRIORITY,
            SEVERITY_LOW => LOW_PRIORITY,
            SEVERITY_INFORMATIONAL => INFORMATIONAL_PRIORITY,
            _ => MEDIUM_PRIORITY,
        };
        self.priority_of_level(flag).map(|row| row.id)
    }

    /// A priority's place from the top, 0 the most urgent; none for an id that is none of the
    /// project's (`getRank`).
    pub(crate) fn priority_rank(&self, id: Option<Uuid>) -> Option<usize> {
        let id = id?;
        sorted(&self.priorities).iter().position(|row| row.id == id)
    }

    /// Whether `priority` ranks above `than`: anything known is more urgent than nothing, and
    /// nothing is more urgent than anything (`isMoreUrgent`).
    pub(crate) fn is_more_urgent(&self, priority: Option<Uuid>, than: Option<Uuid>) -> bool {
        let Some(rank) = self.priority_rank(priority) else {
            return false;
        };
        self.priority_rank(than).is_none_or(|than| rank < than)
    }

    /// Whether `priority` is at least `minimum`: no minimum (or one that is none of the
    /// project's) holds every case, and a case at no known priority meets no minimum
    /// (`isAtLeast`).
    pub fn is_at_least(&self, priority: Option<Uuid>, minimum: Option<Uuid>) -> bool {
        let Some(minimum_rank) = self.priority_rank(minimum) else {
            return true;
        };
        self.priority_rank(priority)
            .is_some_and(|rank| rank <= minimum_rank)
    }

    /// Whether `priority` is at or above the built-in priority of `flag`; false for a project
    /// with none of that level (`isAtLeastLevel`).
    pub(crate) fn is_at_least_level(&self, priority: Option<Uuid>, flag: &'static str) -> bool {
        let Some(level) = self.priority_of_level(flag) else {
            return false;
        };
        match (
            self.priority_rank(priority),
            self.priority_rank(Some(level.id)),
        ) {
            (Some(rank), Some(level_rank)) => rank <= level_rank,
            _ => false,
        }
    }

    /// The priorities at or above the built-in one of `flag`, most urgent first; none for a
    /// project with none of that level.
    pub(crate) fn priorities_from_the_top(&self, flag: &'static str) -> Vec<Uuid> {
        let Some(level) = self.priority_of_level(flag) else {
            return Vec::new();
        };
        let rows = sorted(&self.priorities);
        let count = rows
            .iter()
            .position(|row| row.id == level.id)
            .map_or(0, |rank| rank + 1);
        rows.iter().take(count).map(|row| row.id).collect()
    }

    /// Cannot wait: at or above the critical priority - sent at once, never held for a rollup,
    /// and asked to be acknowledged on a phone (`isCritical`).
    pub(crate) fn is_critical(&self, priority: Option<Uuid>) -> bool {
        self.is_at_least_level(priority, CRITICAL_PRIORITY)
    }

    // ---------- The priority a person is told at (`SecurityCaseNotificationPriority`) ----------

    /// A person's choice as stored: one of the project's priorities, or - empty, or a priority
    /// the project no longer has - the project's high priority
    /// (`readSecurityCaseNotificationMinimum`).
    pub(crate) fn notification_minimum(&self, chosen: Option<Uuid>) -> Option<StateRow> {
        self.priority(chosen)
            .cloned()
            .or_else(|| self.priority_of_level(HIGH_PRIORITY))
    }

    /// Whether a case now at `priority`, last told about at `notified` (nothing yet: none), is
    /// news to a person who chose `minimum`: it reaches their priority now, and did not when
    /// people were last told (`reachesNotificationPriorityNow`).
    pub(crate) fn reaches_notification_priority_now(
        &self,
        priority: Option<Uuid>,
        notified: Option<Uuid>,
        minimum: Option<Uuid>,
    ) -> bool {
        if !self.is_at_least(priority, minimum) {
            return false;
        }
        if self.priority_rank(notified).is_none() {
            return true;
        }
        !self.is_at_least(notified, minimum)
    }

    /// A person's chosen minimum as a choice of the setting: its name, and whether it is the
    /// top priority, the last one or one between - read off the whole list, archived
    /// priorities among them (`getChosenPriorityChoice`).
    pub(crate) fn notification_choice(&self, minimum: &StateRow) -> NotificationChoice {
        let rows = sorted(&self.priorities);
        let last = rows.len().saturating_sub(1);
        rows.iter()
            .position(|row| row.id == minimum.id)
            .map(|index| NotificationChoice {
                name: rows[index].name.clone(),
                kind: if index == last {
                    NotificationChoiceKind::Every
                } else if index == 0 {
                    NotificationChoiceKind::Only
                } else {
                    NotificationChoiceKind::AndAbove
                },
            })
            .unwrap_or_else(|| NotificationChoice {
                name: minimum.name.clone(),
                kind: NotificationChoiceKind::AndAbove,
            })
    }

    // ---------- Statuses (`SecurityCaseStatuses`) ----------

    /// The status `id` names, among the project's (`find`).
    pub fn status(&self, id: Option<Uuid>) -> Option<&StateRow> {
        let id = id?;
        self.statuses.iter().find(|row| row.id == id)
    }

    /// What a case in `row` counts as - the flag of the last built-in status it is at or below,
    /// else its own first flag, else new (`getStage`, by `getStateListReachedBuiltIn`).
    fn stage_of(
        &self,
        row: &StateRow,
        built_in: &BTreeMap<&'static str, StateRow>,
    ) -> &'static str {
        let reached = row.order.and_then(|order| {
            STATUS_FLAGS.iter().rev().find(|flag| {
                built_in
                    .get(*flag)
                    .and_then(|b| b.order)
                    .is_some_and(|b_order| order >= b_order)
            })
        });
        reached
            .copied()
            .or_else(|| row.flags.first().copied())
            .unwrap_or(NEW_STATUS)
    }

    /// What a case in status `id` counts as; none for an id that is none of the project's.
    pub(crate) fn status_stage(&self, id: Option<Uuid>) -> Option<&'static str> {
        let row = self.status(id)?;
        let built_in = built_in_rows(&self.statuses, &STATUS_FLAGS);
        Some(self.stage_of(row, &built_in))
    }

    /// Whether a case in status `id` is closed; false for an unknown status (`isClosed`).
    pub fn is_closed(&self, id: Option<Uuid>) -> bool {
        self.status_stage(id) == Some(CLOSED_STATUS)
    }

    /// The project's new status (`getStatusOfStage(New)`).
    pub(crate) fn new_status(&self) -> Option<Uuid> {
        built_in_rows(&self.statuses, &STATUS_FLAGS)
            .get(NEW_STATUS)
            .map(|row| row.id)
    }

    /// The project's contained status (`getStatusOfStage(Contained)`).
    pub(crate) fn contained_status(&self) -> Option<Uuid> {
        built_in_rows(&self.statuses, &STATUS_FLAGS)
            .get(CONTAINED_STATUS)
            .map(|row| row.id)
    }

    /// The project's closed status (`getStatusOfStage(Closed)`).
    pub(crate) fn closed_status(&self) -> Option<Uuid> {
        built_in_rows(&self.statuses, &STATUS_FLAGS)
            .get(CLOSED_STATUS)
            .map(|row| row.id)
    }

    /// The statuses a case is open in: those that have not reached the closed one
    /// (`getOpenStatusIds`).
    pub(crate) fn open_status_ids(&self) -> Vec<Uuid> {
        let built_in = built_in_rows(&self.statuses, &STATUS_FLAGS);
        sorted(&self.statuses)
            .into_iter()
            .filter(|row| self.stage_of(row, &built_in) != CLOSED_STATUS)
            .map(|row| row.id)
            .collect()
    }

    /// The statuses that close a case: the closed one and those below it (`getClosedStatusIds`).
    pub(crate) fn closed_status_ids(&self) -> Vec<Uuid> {
        let built_in = built_in_rows(&self.statuses, &STATUS_FLAGS);
        sorted(&self.statuses)
            .into_iter()
            .filter(|row| self.stage_of(row, &built_in) == CLOSED_STATUS)
            .map(|row| row.id)
            .collect()
    }

    /// What moving a case from `from` to `to` records on it (`SecurityCaseStatuses.getStatusChange`).
    pub fn status_change(&self, from: Option<Uuid>, to: Option<Uuid>) -> StatusChange {
        let from_stage = self.status_stage(from);
        let Some(to_stage) = self.status_stage(to) else {
            return StatusChange::default();
        };
        let stage_rank = |stage: Option<&'static str>| -> isize {
            match stage {
                Some(NEW_STATUS) => 0,
                Some(ACKNOWLEDGED_STATUS) => 1,
                Some(CONTAINED_STATUS) => 2,
                Some(CLOSED_STATUS) => 3,
                _ => -1,
            }
        };
        StatusChange {
            acknowledges: stage_rank(Some(to_stage)) >= 1,
            contains: to_stage == CONTAINED_STATUS,
            closes: to_stage == CLOSED_STATUS && from_stage != Some(CLOSED_STATUS),
            reopens: from_stage == Some(CLOSED_STATUS) && to_stage != CLOSED_STATUS,
        }
    }

    /// What a new case created in status `to` records on it (`getCreatedStatusChange`).
    pub fn created_status_change(&self, to: Option<Uuid>) -> StatusChange {
        self.status_change(None, to)
    }

    // ---------- AI hold threshold priorities (`SecurityCaseAiHoldPriorities`) ----------

    /// The priority cases are held below: `picked_priority_id` while it is one of the project's
    /// non-archived priorities, else the built-in High priority (`getSecurityCaseAiHoldThreshold`).
    pub fn ai_hold_threshold(&self, picked_priority_id: Option<Uuid>) -> Option<StateRow> {
        if let Some(picked) = self.priority(picked_priority_id) {
            if !picked.is_archived {
                return Some(picked.clone());
            }
        }
        self.priority_of_level(HIGH_PRIORITY)
    }

    /// The project's most urgent non-archived priority (`getSecurityCaseHighestPriority`).
    pub fn highest_priority(&self) -> Option<StateRow> {
        sorted(&self.priorities)
            .into_iter()
            .find(|priority| !priority.is_archived)
    }

    /// Whether `priority_id` is the project's most urgent non-archived priority
    /// (`isSecurityCaseAtHighestPriority`).
    pub fn is_at_highest_priority(&self, priority_id: Option<Uuid>) -> bool {
        let Some(priority_id) = priority_id else {
            return false;
        };
        self.highest_priority()
            .is_some_and(|highest| highest.id == priority_id)
    }

    /// Whether a case at `priority_id` is below the AI hold threshold and not at the highest
    /// priority (`isSecurityCaseBelowAiHoldThreshold`).
    pub fn is_below_ai_hold_threshold(
        &self,
        priority_id: Option<Uuid>,
        picked_priority_id: Option<Uuid>,
    ) -> bool {
        let Some(threshold) = self.ai_hold_threshold(picked_priority_id) else {
            return false;
        };
        if self.priority_rank(priority_id).is_none() {
            return false;
        }
        if self.is_at_highest_priority(priority_id) {
            return false;
        }
        !self.is_at_least(priority_id, Some(threshold.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(order: f64, name: &str, flags: &[&'static str]) -> StateRow {
        StateRow {
            name: name.to_string(),
            ..StateRow::at(order, flags)
        }
    }

    #[test]
    fn a_severity_opens_its_case_at_the_priority_of_its_level() {
        let critical = StateRow::at(1.0, &[CRITICAL_PRIORITY]);
        let high = StateRow::at(2.0, &[HIGH_PRIORITY]);
        let medium = StateRow::at(3.0, &[MEDIUM_PRIORITY]);
        let values = CaseValues {
            priorities: vec![medium.clone(), critical.clone(), high.clone()],
            statuses: Vec::new(),
        };
        assert_eq!(values.priority_for_severity("Fatal"), Some(critical.id));
        assert_eq!(values.priority_for_severity("High"), Some(high.id));
        assert_eq!(values.priority_for_severity("Unknown"), Some(medium.id));
        assert_eq!(values.priority_for_severity("Low"), None);
        assert!(values.is_more_urgent(Some(critical.id), Some(high.id)));
        assert!(!values.is_more_urgent(Some(medium.id), Some(high.id)));
        assert!(values.is_more_urgent(Some(medium.id), None));
        assert!(values.is_at_least(Some(critical.id), Some(high.id)));
        assert!(!values.is_at_least(Some(medium.id), Some(high.id)));
        assert!(values.is_at_least(None, None));
        assert!(values.is_critical(Some(critical.id)));
        assert!(!values.is_critical(Some(high.id)));
    }

    #[test]
    fn a_project_of_its_own_ranks_its_priority_where_it_sits() {
        // An "Emergency" above Critical is critical too, as Node ranks it.
        let emergency = named(0.5, "Emergency", &[]);
        let critical = named(1.0, "Critical", &[CRITICAL_PRIORITY]);
        let high = named(2.0, "High", &[HIGH_PRIORITY]);
        let low = named(4.0, "Low", &[LOW_PRIORITY]);
        let values = CaseValues {
            priorities: vec![
                low.clone(),
                high.clone(),
                critical.clone(),
                emergency.clone(),
            ],
            statuses: Vec::new(),
        };
        assert!(values.is_critical(Some(emergency.id)));
        assert_eq!(values.priority_rank(Some(emergency.id)), Some(0));
        assert_eq!(values.priority_rank(Some(Uuid::new_v4())), None);
        // High and what stands above it; a project without a medium priority has none of those.
        assert_eq!(
            values.priorities_from_the_top(HIGH_PRIORITY),
            vec![emergency.id, critical.id, high.id]
        );
        assert!(values.priorities_from_the_top(MEDIUM_PRIORITY).is_empty());
    }

    #[test]
    fn a_person_hears_at_their_priority_once_and_high_and_above_when_they_chose_none() {
        let critical = named(1.0, "Critical", &[CRITICAL_PRIORITY]);
        let high = named(2.0, "High", &[HIGH_PRIORITY]);
        let medium = named(3.0, "Medium", &[MEDIUM_PRIORITY]);
        let low = named(4.0, "Low", &[LOW_PRIORITY]);
        let values = CaseValues {
            priorities: vec![critical.clone(), high.clone(), medium.clone(), low.clone()],
            statuses: Vec::new(),
        };
        // No choice, or a priority gone: the project's high one.
        assert_eq!(
            values.notification_minimum(None).map(|r| r.id),
            Some(high.id)
        );
        assert_eq!(
            values
                .notification_minimum(Some(Uuid::new_v4()))
                .map(|r| r.id),
            Some(high.id)
        );
        assert_eq!(
            values.notification_minimum(Some(low.id)).map(|r| r.id),
            Some(low.id)
        );
        // A Medium case that rises to Critical reaches who chose High or Critical; who chose
        // Medium heard of it when it opened.
        let (c, h, m) = (Some(critical.id), Some(high.id), Some(medium.id));
        assert!(values.reaches_notification_priority_now(c, m, h));
        assert!(values.reaches_notification_priority_now(c, m, c));
        assert!(!values.reaches_notification_priority_now(c, m, m));
        assert!(values.reaches_notification_priority_now(m, None, m));
        assert!(!values.reaches_notification_priority_now(m, None, h));
        // The choices read off the whole list.
        assert_eq!(
            values.notification_choice(&critical).describe(),
            "Critical only"
        );
        assert_eq!(
            values.notification_choice(&high).describe(),
            "High and above"
        );
        assert_eq!(values.notification_choice(&low).describe(), "Every case");
    }

    #[test]
    fn a_case_is_open_until_its_status_reaches_the_closed_one() {
        let new = StateRow::at(1.0, &[NEW_STATUS]);
        let investigating = StateRow::at(2.0, &[ACKNOWLEDGED_STATUS]);
        let custom = StateRow::at(2.5, &[]);
        let closed = StateRow::at(4.0, &[CLOSED_STATUS]);
        let after_closed = StateRow::at(5.0, &[]);
        let values = CaseValues {
            priorities: Vec::new(),
            statuses: vec![
                closed.clone(),
                new.clone(),
                investigating.clone(),
                custom.clone(),
                after_closed.clone(),
            ],
        };
        assert_eq!(values.new_status(), Some(new.id));
        let open = values.open_status_ids();
        assert_eq!(open, vec![new.id, investigating.id, custom.id]);
        assert_eq!(values.closed_status_ids(), vec![closed.id, after_closed.id]);
        assert!(values.is_closed(Some(closed.id)));
        assert!(values.is_closed(Some(after_closed.id)));
        assert!(!values.is_closed(Some(custom.id)));
        assert!(!values.is_closed(Some(Uuid::new_v4())));
        assert_eq!(
            values.status_stage(Some(custom.id)),
            Some(ACKNOWLEDGED_STATUS)
        );
    }

    #[test]
    fn a_target_is_a_whole_number_of_minutes_up_to_a_year() {
        assert_eq!(read_target_minutes(Some(15)), Some(15));
        assert_eq!(read_target_minutes(Some(0)), None);
        assert_eq!(read_target_minutes(Some(-5)), None);
        assert_eq!(read_target_minutes(Some(MAX_TARGET_IN_MINUTES + 1)), None);
        assert_eq!(read_target_minutes(None), None);
    }
}
