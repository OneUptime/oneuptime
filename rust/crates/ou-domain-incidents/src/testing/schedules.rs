//! The on-call schedules of a test whose stores are in memory, as rows that a service reads.

use crate::state::{DomainError, IncidentsDomainState, OnCallScheduleRecord};
use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What finds, with a caller's permissions, those of `schedules`, their layers and the people in
/// them, and those of the policies and overrides of `project_id`, that Node's tables would answer
/// them with: where the stores are in memory, which keep no such rows, a service over rows made
/// of them. `None` over Node's tables.
pub(crate) async fn service_over_schedules(
    state: &IncidentsDomainState,
    project_id: &str,
    schedules: &[OnCallScheduleRecord],
) -> Result<Option<Arc<PgService>>, DomainError> {
    if state.incidents_store.pg_pool().is_some() {
        return Ok(None);
    }
    let policies = state.oncall_store.list_policies(project_id).await?;
    let overrides = state.oncall_store.list_overrides(project_id).await?;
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
    for policy in &policies {
        let (id, project) = (&policy.id, &policy.project_id);
        let row = json!({ "_id": id, "projectId": project });
        add("OnCallDutyPolicy", row);
        for team in &policy.owner_team_ids {
            let row = json!({ "projectId": project, "onCallDutyPolicyId": id, "teamId": team });
            add("OnCallDutyPolicyOwnerTeam", row);
        }
    }
    for item in &overrides {
        let row = json!({
            "_id": item.id,
            "projectId": item.project_id,
            "onCallDutyPolicyId": item.record.on_call_duty_policy_id,
            "onCallDutyPolicyScheduleId": item.record.on_call_duty_policy_schedule_id,
        });
        add("OnCallDutyPolicyUserOverride", row);
    }
    let config = PgServiceConfig::without_key();
    let service = PgService::new(Arc::new(rows), config);
    Ok(Some(Arc::new(service)))
}
