//! The on-call schedules of a test whose stores are in memory, as rows that a service reads.

use crate::state::{IncidentsDomainState, OnCallScheduleRecord};
use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What finds, with a caller's permissions, those of `schedules`, their layers and the people in
/// them that Node's tables would answer them with: where the stores are in memory, which keep no
/// such rows, a service over rows made of `schedules`. `None` over Node's tables.
pub(crate) fn service_over_schedules(
    state: &IncidentsDomainState,
    schedules: &[OnCallScheduleRecord],
) -> Option<Arc<PgService>> {
    if state.incidents_store.pg_pool().is_some() {
        return None;
    }
    let rows = InMemoryPgExecutor::new();
    let add = |table: &str, row: Value| {
        if let Value::Object(row) = row {
            rows.seed_row(table, row);
        }
    };
    for schedule in schedules {
        let (id, project) = (&schedule.id, &schedule.project_id);
        let of_it = |column: &str, value: &str| json!({ "projectId": project, "onCallDutyPolicyScheduleId": id, column: value });
        let row = json!({ "_id": id, "projectId": project });
        add("OnCallDutyPolicySchedule", row);
        for user in &schedule.owner_user_ids {
            add("OnCallDutyPolicyScheduleOwnerUser", of_it("userId", user));
        }
        for team in &schedule.owner_team_ids {
            add("OnCallDutyPolicyScheduleOwnerTeam", of_it("teamId", team));
        }
        for label in &schedule.label_ids {
            if let (Ok(id), Ok(label)) = (Uuid::parse_str(id), Uuid::parse_str(label)) {
                rows.seed_m2m("OnCallDutyPolicyScheduleLabel", id, label);
            }
        }
        for layer in &schedule.layers {
            add("OnCallDutyPolicyScheduleLayer", of_it("_id", &layer.id));
            for person in &layer.layer_users {
                add(
                    "OnCallDutyPolicyScheduleLayerUser",
                    of_it("_id", &person.id),
                );
            }
        }
    }
    let config = PgServiceConfig::without_key();
    Some(Arc::new(PgService::new(Arc::new(rows), config)))
}
