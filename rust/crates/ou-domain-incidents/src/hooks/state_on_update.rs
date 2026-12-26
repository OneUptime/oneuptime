//! A record's current state written by an update: an incident's, an alert's, an episode's or a
//! scheduled maintenance event's (`ServerOwned.AfterCreate`), which Node's API took from whoever
//! may update the record (#14949).
//!
//! - Before anything is written, the move is held to the rule every new row of the record's
//!   state timeline is held to (`StateMoveCheck.assertUpdateMovesAllowed`): never back up the
//!   project's list of states, refused in the timeline's own words. Writing the state a record
//!   is in already moves nothing, and is left alone. OneUptime's own writes of the state follow
//!   the record's timeline, and are not asked.
//! - Once it is saved, the state is a change of the record's state, recorded on its state
//!   timeline like any other (`changeIncidentState`, `changeAlertState`, `changeEpisodeState`,
//!   `changeScheduledMaintenanceState` in `onUpdateSuccess`): the timeline's hooks move the
//!   record and do all that follows a move - its owners are told, its feed and its channels hear
//!   of it, its on-call policies, SLA and monitors follow. A record whose timeline holds the
//!   state already records nothing, nor does a write made in no project (OneUptime's own, which
//!   the timeline's hooks make when they move the record).

use super::records::written_by_api_key;
use super::{columns, find_rows, id_of, object, read, refuse, table};
use crate::state::StateTimelineRecordKind;
use crate::state_timeline::{StateMoveState, StateMoveUtil};
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{DbError, HookContext, InteractionProps, PgRow, UpdateBy};
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// What a state timeline row says changed an incident's state, when an update wrote it
/// (`STATE_CHANGED_WITH_INCIDENT`).
pub const STATE_CHANGED_WITH_INCIDENT: &str =
    "This status was changed when the incident was updated.";

/// What a state timeline row says changed an alert's state, when an update wrote it
/// (`STATE_CHANGED_WITH_ALERT`).
pub const STATE_CHANGED_WITH_ALERT: &str = "This status was changed when the alert was updated.";

/// What a state timeline row says changed an episode's state, when an update wrote it
/// (`STATE_CHANGED_WITH_EPISODE`).
pub const STATE_CHANGED_WITH_EPISODE: &str = "State was changed when the episode was updated.";

/// A record whose update may write its current state, and the state timeline that records it.
#[derive(Debug, Clone, Copy)]
pub(super) struct StateWrittenByUpdate {
    /// The record, as a state move names it.
    pub kind: StateTimelineRecordKind,
    /// The record's two names of its current state, the ID column first, and the state's title.
    pub state_keys: [&'static str; 2],
    pub state_title: &'static str,
    /// The table of the project's states.
    pub state_table: &'static str,
    /// Its state timeline: the table, the timeline's column naming the record, and its column
    /// of the state.
    pub timeline_table: &'static str,
    pub record_column: &'static str,
    pub timeline_state_column: &'static str,
    /// What the timeline row says caused the change, if anything.
    pub root_cause: Option<&'static str>,
    /// Whether the row is to tell the status pages' subscribers, who have not been told yet.
    pub tells_subscribers: bool,
    /// Whether the row names the API key that made the update, when no person did
    /// (`FeedApiKeyActorUtil`): an incident's does.
    pub names_api_key: bool,
}

/// An incident's state (`IncidentService`).
pub(super) const INCIDENT_STATE: StateWrittenByUpdate = StateWrittenByUpdate {
    kind: StateTimelineRecordKind::Incident,
    state_keys: ["currentIncidentStateId", "currentIncidentState"],
    state_title: "Incident State",
    state_table: "IncidentState",
    timeline_table: "IncidentStateTimeline",
    record_column: "incidentId",
    timeline_state_column: "incidentStateId",
    root_cause: Some(STATE_CHANGED_WITH_INCIDENT),
    tells_subscribers: true,
    names_api_key: true,
};

/// An alert's state (`AlertService`).
pub(super) const ALERT_STATE: StateWrittenByUpdate = StateWrittenByUpdate {
    kind: StateTimelineRecordKind::Alert,
    state_keys: ["currentAlertStateId", "currentAlertState"],
    state_title: "Alert State",
    state_table: "AlertState",
    timeline_table: "AlertStateTimeline",
    record_column: "alertId",
    timeline_state_column: "alertStateId",
    root_cause: Some(STATE_CHANGED_WITH_ALERT),
    tells_subscribers: false,
    names_api_key: false,
};

/// An incident episode's state (`IncidentEpisodeService`).
pub(super) const INCIDENT_EPISODE_STATE: StateWrittenByUpdate = StateWrittenByUpdate {
    kind: StateTimelineRecordKind::IncidentEpisode,
    state_keys: ["currentIncidentStateId", "currentIncidentState"],
    state_title: "Incident State",
    state_table: "IncidentState",
    timeline_table: "IncidentEpisodeStateTimeline",
    record_column: "incidentEpisodeId",
    timeline_state_column: "incidentStateId",
    root_cause: Some(STATE_CHANGED_WITH_EPISODE),
    tells_subscribers: false,
    names_api_key: false,
};

/// An alert episode's state (`AlertEpisodeService`).
pub(super) const ALERT_EPISODE_STATE: StateWrittenByUpdate = StateWrittenByUpdate {
    kind: StateTimelineRecordKind::AlertEpisode,
    state_keys: ["currentAlertStateId", "currentAlertState"],
    state_title: "Alert State",
    state_table: "AlertState",
    timeline_table: "AlertEpisodeStateTimeline",
    record_column: "alertEpisodeId",
    timeline_state_column: "alertStateId",
    root_cause: Some(STATE_CHANGED_WITH_EPISODE),
    tells_subscribers: false,
    names_api_key: false,
};

/// A scheduled maintenance event's state (`ScheduledMaintenanceService`).
pub(super) const SCHEDULED_MAINTENANCE_STATE: StateWrittenByUpdate = StateWrittenByUpdate {
    kind: StateTimelineRecordKind::ScheduledMaintenance,
    state_keys: [
        "currentScheduledMaintenanceStateId",
        "currentScheduledMaintenanceState",
    ],
    state_title: "Scheduled Maintenance State",
    state_table: "ScheduledMaintenanceState",
    timeline_table: "ScheduledMaintenanceStateTimeline",
    record_column: "scheduledMaintenanceId",
    timeline_state_column: "scheduledMaintenanceStateId",
    root_cause: None,
    tells_subscribers: true,
    names_api_key: false,
};

/// An id as a state move compares it: trimmed and lower-cased (`StateMoveCheck.toId`).
fn normalized(id: &str) -> String {
    id.trim().to_lowercase()
}

/// A state's place in its list, as its row holds it.
fn order_of(state: &PgRow) -> Option<i32> {
    match state.get("order")? {
        Value::Number(order) => order.as_i64().and_then(|order| i32::try_from(order).ok()),
        Value::String(order) => order.trim().parse().ok(),
        _ => None,
    }
}

impl StateWrittenByUpdate {
    /// The project's states, with their names and places (`getAllIncidentStates` and its
    /// kin, read as OneUptime reads them).
    async fn project_states(
        &self,
        ctx: HookContext<'_>,
        project_id: &str,
    ) -> Result<Vec<StateMoveState>, DbError> {
        let query = object([("projectId", json!(project_id))]);
        let rows = read(
            ctx,
            self.state_table,
            query,
            &["_id", "name", "order"],
            Some(("order", "ASC")),
        )
        .await?;
        Ok(rows
            .iter()
            .map(|row| StateMoveState {
                id: normalized(&id_of(row, "_id")),
                name: row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                order: order_of(row),
            })
            .collect())
    }

    /// Node's `StateMoveCheck.assertUpdateMovesAllowed`, asked before anything is written: the
    /// state the update writes is a move of each record it writes, from the state the record is
    /// in, refused for any of them as a new row of its timeline would be - back up the project's
    /// list of states. The rows are those the update writes, and the update is held to them; the
    /// project's states are read once for each project. An update that writes no state, or that
    /// OneUptime makes, reads nothing.
    pub(super) async fn check_move(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let written = read_consistent(&update_by.data, &self.state_keys, self.state_title)?;
        let Some(written) = written.filter(|_| !update_by.props.is_root) else {
            return Ok(());
        };
        let written = normalized(&written);
        let [state_column, _] = self.state_keys;
        let select = columns(&["_id", "projectId", state_column]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        let mut states_of_project: HashMap<String, Vec<StateMoveState>> = HashMap::new();
        for row in &rows {
            let current = normalized(&id_of(row, state_column));
            // Writing the state the record is in moves nothing.
            if current.is_empty() || current == written {
                continue;
            }
            let project = normalized(&id_of(row, "projectId"));
            if project.is_empty() {
                continue;
            }
            if !states_of_project.contains_key(&project) {
                let states = self.project_states(ctx, &project).await?;
                states_of_project.insert(project.clone(), states);
            }
            let states = states_of_project
                .get(&project)
                .map(Vec::as_slice)
                .unwrap_or_default();
            // A state the list does not have has no place, and is compared by its id alone.
            let state = |id: &str| {
                states
                    .iter()
                    .find(|state| state.id == id)
                    .cloned()
                    .unwrap_or_else(|| StateMoveState {
                        id: id.to_string(),
                        name: String::new(),
                        order: None,
                    })
            };
            let (from, to) = (state(&current), state(&written));
            if let Some(refusal) =
                StateMoveUtil::get_move_refusal(self.kind, Some(&from), &to, None, false)
            {
                return refuse(refusal);
            }
        }
        Ok(())
    }

    /// The state the update wrote, once it is saved, recorded on the state timeline of each
    /// record it wrote, as OneUptime (`changeIncidentState` and its kin): a row in the state,
    /// its owners to be told, saying why. A record whose latest row holds the state already
    /// records nothing, nor does an update made in no project. Returns the IDs of records whose
    /// state was newly recorded on the timeline.
    pub(super) async fn record_move(
        &self,
        ctx: HookContext<'_>,
        update_by: &UpdateBy,
        updated_ids: &[Uuid],
    ) -> Result<Vec<Uuid>, DbError> {
        let written = read_consistent(&update_by.data, &self.state_keys, self.state_title)?;
        let (Some(state), Some(project)) = (written, update_by.props.tenant_id.as_deref()) else {
            return Ok(Vec::new());
        };
        let timelines = table(self.timeline_table)?;
        let mut props = InteractionProps::root();
        if self.names_api_key {
            written_by_api_key(&mut props, &update_by.props);
        }
        let mut moved = Vec::new();
        for &record_uuid in updated_ids {
            let record = record_uuid.to_string();
            let query = object([
                (self.record_column, json!(record)),
                ("projectId", json!(project)),
            ]);
            let select = columns(&["_id", self.timeline_state_column]);
            let latest = find_rows(
                ctx,
                self.timeline_table,
                query,
                select,
                Some(("createdAt", "DESC")),
                1,
            )
            .await?;
            let is_in_state = latest.first().is_some_and(|row| {
                normalized(&id_of(row, self.timeline_state_column)) == normalized(&state)
            });
            if is_in_state {
                continue;
            }
            let row = self.line_of_update(project, &record, &state);
            ctx.service
                .create(timelines, row, &props, Vec::new())
                .await?;
            moved.push(record_uuid);
        }
        Ok(moved)
    }

    /// The row a state timeline has for a state that an update wrote.
    pub(super) fn line_of_update(&self, project: &str, record: &str, state: &str) -> PgRow {
        let mut row = object([
            (self.record_column, json!(record)),
            (self.timeline_state_column, json!(state)),
            ("projectId", json!(project)),
            ("isOwnerNotified", json!(false)),
        ]);
        if self.tells_subscribers {
            row.insert(
                "shouldStatusPageSubscribersBeNotified".to_string(),
                json!(true),
            );
            row.insert("subscriberNotificationStatus".to_string(), json!("Pending"));
        }
        if let Some(root_cause) = self.root_cause {
            row.insert("rootCause".to_string(), json!(root_cause));
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_places_are_read_as_a_state_move_reads_them() {
        assert_eq!(normalized("  AbC-1 "), "abc-1");
        let state = |order: Value| object([("order", order)]);
        assert_eq!(order_of(&state(json!(3))), Some(3));
        assert_eq!(order_of(&state(json!(" 7 "))), Some(7));
        assert_eq!(order_of(&state(json!(null))), None);
        assert_eq!(order_of(&state(json!("second"))), None);
        assert_eq!(order_of(&PgRow::new()), None);
    }

    /// Each record's state is held to its own list and recorded on its own timeline, naming
    /// the record as its timeline does, with the words Node's services wrote.
    #[test]
    fn each_record_names_its_own_state_and_timeline() {
        let records = [
            INCIDENT_STATE,
            ALERT_STATE,
            INCIDENT_EPISODE_STATE,
            ALERT_EPISODE_STATE,
            SCHEDULED_MAINTENANCE_STATE,
        ];
        for record in records {
            let timeline = ou_db_pg::metadata::find_table(record.timeline_table);
            let timeline = timeline.map(|timeline| {
                (
                    timeline.find_column(record.record_column).is_some(),
                    timeline.find_column(record.timeline_state_column).is_some(),
                )
            });
            assert_eq!(timeline, Some((true, true)), "{}", record.timeline_table);
            assert!(ou_db_pg::metadata::find_table(record.state_table).is_some());
        }
        let only_incidents_name_their_key: Vec<bool> =
            records.iter().map(|record| record.names_api_key).collect();
        assert_eq!(
            only_incidents_name_their_key,
            [true, false, false, false, false]
        );
        assert_eq!(SCHEDULED_MAINTENANCE_STATE.root_cause, None);
        assert_eq!(
            INCIDENT_EPISODE_STATE.root_cause,
            ALERT_EPISODE_STATE.root_cause
        );
    }
}
