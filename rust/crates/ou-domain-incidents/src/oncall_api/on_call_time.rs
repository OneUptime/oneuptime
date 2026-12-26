//! `OnCallDutyPolicyTimeLogAPI`: the report of on-call time, which says how long each person was
//! on call in a range (`OnCallTimeByUserQuery`).
//!
//! Its logs are those that the list of on-call time logs finds for whoever asks, and it names
//! people as that list names them. A log its reader may not read counts for nobody.

use super::resolve_auth;
use super::timeline::iso_millis;
use crate::hooks::moment_of;
use crate::incidents_api::pg_service_for_request;
use crate::schedule_math::OnCallTimeTally;
use crate::state::{
    assert_authenticated_project_member, json_no_cache, parse_uuid, DomainError,
    IncidentsDomainState,
};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Json;
use chrono::{DateTime, SubsecRound, Utc};
use ou_db_pg::table_permission::{assert_can_operate_on_table, ModelPermissions};
use ou_db_pg::{find_table, relation_id, DatabaseRequestType, InteractionProps, PgRow, PgService};
use ou_schema_ir::table_permissions as ir_table_permissions;
use ou_wire::LIMIT_MAX;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

const TIME_LOG: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::ON_CALL_DUTY_POLICY_TIME_LOG);

/// What the report draws of a person beside their id.
const DRAWN_OF_A_PERSON: [&str; 3] = ["name", "email", "profilePictureId"];

/// The range `readOnCallTimeByUserRequest` reads: when it starts and when it ends, each a
/// moment in ISO 8601. Read here as RFC 3339, which Node's reader takes too; it also takes a
/// time without seconds, or an offset without its colon, which are refused here.
///
/// `onCallDutyPolicyId`, which Node has no word for and so never sends, counts only that
/// policy's logs: a filter of this port's own callers, kept for them.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MinutesByUserRequest {
    #[serde(default)]
    starts_at: Option<Value>,
    #[serde(default)]
    ends_at: Option<Value>,
    #[serde(default)]
    on_call_duty_policy_id: Option<String>,
}

/// A moment of the range, as `readOnCallTimeByUserRequest` reads one: none when it is not
/// a date with its time and offset.
fn range_moment(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc).trunc_subsecs(3))
}

pub(super) async fn time_log_minutes_by_user(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<MinutesByUserRequest>,
) -> Result<Response, DomainError> {
    let mut props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    props.tenant_id = Some(project_id.clone());
    props.is_multi_tenant_request = false;
    assert_can_operate_on_table(
        &TIME_LOG,
        &props,
        DatabaseRequestType::Read,
        "You do not have permission to read this project's on-call time logs.",
    )?;
    let (Some(starts_at), Some(ends_at)) = (
        range_moment(body.starts_at.as_ref()),
        range_moment(body.ends_at.as_ref()),
    ) else {
        return Err(DomainError::BadData(
            "The request must say when the range starts and when it ends, as dates.".to_string(),
        ));
    };

    // Started before the range ends, and ended after it starts or still going on.
    let mut query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        (
            "startsAt".to_string(),
            json!({ "_type": "LessThan", "value": iso_millis(ends_at) }),
        ),
        (
            "endsAt".to_string(),
            json!({ "_type": "GreaterThanOrNull", "value": iso_millis(starts_at) }),
        ),
    ]);
    if let Some(policy) = body.on_call_duty_policy_id.as_deref() {
        if !policy.trim().is_empty() {
            let policy = parse_uuid(policy, "Invalid policy ID.")?;
            query.insert("onCallDutyPolicyId".to_string(), json!(policy));
        }
    }

    #[cfg(feature = "testing")]
    let in_memory = crate::testing::service_over_time_logs(&state, &project_id).await?;
    #[cfg(not(feature = "testing"))]
    let in_memory = None;
    let service = in_memory
        .or_else(|| pg_service_for_request(&state))
        .ok_or_else(|| {
            DomainError::Internal("There is no database to read on-call time logs from.".into())
        })?;
    let tally = OnCallTimeTally::new((starts_at, ends_at), state.clock.now());
    let users = time_by_person(&service, &props, query, tally).await?;
    Ok(json_no_cache(&json!({ "users": users })))
}

/// An entry for each person with a log that `query` finds for `props`: who they are, and their
/// minutes. The logs are read in batches, each past the last id of the one before.
async fn time_by_person(
    service: &PgService,
    props: &InteractionProps,
    mut query: Map<String, Value>,
    mut tally: OnCallTimeTally,
) -> Result<Vec<Value>, DomainError> {
    let table = find_table(TIME_LOG.table_name)
        .ok_or_else(|| DomainError::Internal("There is no table of on-call time logs.".into()))?;
    let wanted = |column: &str| (column.to_string(), Value::Bool(true));
    let person = Map::from_iter(DRAWN_OF_A_PERSON.map(wanted));
    let mut select = Map::from_iter(["_id", "userId", "startsAt", "endsAt"].map(wanted));
    select.insert("user".to_string(), Value::Object(person));
    let sort = Map::from_iter([("_id".to_string(), json!("ASC"))]);

    let mut people: HashMap<String, Value> = HashMap::new();
    loop {
        let logs = service
            .find_by(
                table,
                query.clone(),
                Some(&select),
                Some(&sort),
                0,
                LIMIT_MAX,
                props,
                false,
            )
            .await?
            .rows;
        for log in &logs {
            count_log(&mut tally, &mut people, log);
        }
        let is_full = logs.len() >= LIMIT_MAX as usize;
        match logs.last().and_then(|log| log.get("_id")) {
            Some(last) if is_full => {
                let past_it = json!({ "_type": "GreaterThan", "value": last });
                query.insert("_id".to_string(), past_it);
            }
            _ => break,
        }
    }
    Ok(tally
        .minutes_by_person()
        .into_iter()
        .map(|(id, minutes)| {
            let user = people.remove(&id);
            json!({ "userId": id, "minutes": minutes, "user": user })
        })
        .collect())
}

/// Counts `log` for its person, and keeps who they are. A log whose person's account is gone
/// names nobody, and counts for nobody.
fn count_log(tally: &mut OnCallTimeTally, people: &mut HashMap<String, Value>, log: &PgRow) {
    let id = |column: &str| log.get(column).and_then(relation_id::read);
    let (Some(log_id), Some(user_id), Some(starts_at), Some(user)) = (
        id("_id"),
        id("userId"),
        log.get("startsAt").and_then(moment_of),
        log.get("user").and_then(Value::as_object),
    ) else {
        return;
    };
    let ends_at = log.get("endsAt").and_then(moment_of);
    let stint = (user_id.to_lowercase(), starts_at, ends_at);
    tally.add(&log_id, &stint);
    people
        .entry(stint.0)
        .or_insert_with_key(|id| person_drawn(id, user));
}

/// The person `id` as the report draws them: what `user` says of them that is filled in.
fn person_drawn(id: &str, user: &PgRow) -> Value {
    let mut drawn = Map::from_iter([("_id".to_string(), json!(id))]);
    for column in DRAWN_OF_A_PERSON {
        let text = user.get(column).and_then(Value::as_str);
        if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
            drawn.insert(column.to_string(), json!(text));
        }
    }
    Value::Object(drawn)
}
