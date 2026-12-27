//! `POST /who-is-told/draft`: whom a monitor somebody is setting up would tell (#7055) - Create
//! Monitor's form, or the criteria of a saved monitor being edited. It keeps nothing.

use super::*;
use ou_db_pg::creator_owner::is_creator_made_owner;
use ou_schema_ir::MONITOR_TYPES;

/// The most labels a draft is read with: a form never holds more.
const DRAFT_MAX_LABELS: usize = 500;

/// The most characters a draft's name and its description are read with.
const DRAFT_MAX_TEXT_LENGTH: usize = 1000;

/// What a draft says of a monitor not saved yet, beside its name, type and steps.
pub(super) struct NewMonitor {
    /// Its description, which a title can name.
    pub(super) description: String,
    /// The labels it is to have.
    pub(super) label_ids: Vec<String>,
    /// Who makes it, and so owns it: nobody when that is an API key or a server admin.
    pub(super) creator_user_id: Option<String>,
}

/// The labels a draft names, each once (`readDraftFromBody`): what is no ID is left out.
fn draft_label_ids(sent: Option<&Value>) -> Vec<String> {
    let sent = sent.and_then(Value::as_array).into_iter().flatten();
    let mut ids: Vec<String> = Vec::new();
    for id in sent.take(DRAFT_MAX_LABELS).filter_map(Value::as_str) {
        let id = id.to_lowercase();
        if is_uuid_text(&id) && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// Seeing whom a new monitor tells takes what creating it takes (`checkCallerMayCreate`): the
/// permission to create one, every column it is written with, its labels, and what a permission
/// limited to labels or to owned records reaches. Refused as its create would be.
async fn assert_may_create(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    monitor: &MonitorSummary,
    new_monitor: &NewMonitor,
) -> Result<(), DomainError> {
    assert_credential_can_write(props)?;
    MONITOR_CREATE.assert_held(props, &monitor.project_id, "create")?;
    let (Some(service), Some(table)) = (pg_service_for_request(state), find_table("Monitor"))
    else {
        return Ok(());
    };
    let labels = new_monitor.label_ids.iter();
    let labels: Vec<Value> = labels.map(|id| json!({ "_id": id })).collect();
    let written = [
        ("projectId", json!(monitor.project_id)),
        ("name", json!(monitor.name)),
        ("description", json!(new_monitor.description)),
        ("monitorType", json!(monitor.monitor_type)),
        ("monitorSteps", json!(monitor.monitor_steps)),
        ("labels", json!(labels)),
    ];
    let written = written.map(|(column, value)| (column.to_string(), value));
    service
        .check_caller_may_create(table, Map::from_iter(written), props)
        .await?;
    Ok(())
}

pub(super) async fn who_is_told_draft(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;

    // `readDraftFromBody`: a type that is one of `MonitorType`'s, and the saved monitor's ID
    // when the draft edits one.
    let monitor_type = body_map
        .get("monitorType")
        .and_then(Value::as_str)
        .filter(|s| MONITOR_TYPES.contains(s))
        .ok_or_else(|| {
            DomainError::BadData("Send the monitor's type as monitorType.".to_string())
        })?;
    let saved_monitor_id = match body_map.get("monitorId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if id.is_empty() => None,
        Some(Value::String(id)) if is_uuid_text(id) => Some(id.to_lowercase()),
        Some(_) => {
            return Err(DomainError::BadData(
                "Send monitorId as the monitor's ID, or leave it out for a monitor not saved yet."
                    .to_string(),
            ));
        }
    };

    let steps = body_map
        .get("monitorSteps")
        .filter(|v| v.is_object())
        .ok_or_else(|| {
            DomainError::BadData("Send the monitor's steps as monitorSteps.".to_string())
        })?;

    // Optional legacy `onCallPolicyIds` array alongside real Dashboard `monitorStepsInstanceArray`.
    let on_call_policy_ids = parse_uuid_list(steps.get("onCallPolicyIds"), "onCallPolicyIds", 100)?;

    let text = |field: &str| -> String {
        let sent = body_map.get(field).and_then(Value::as_str);
        let sent = sent.unwrap_or_default().chars();
        sent.take(DRAFT_MAX_TEXT_LENGTH).collect()
    };
    let name = text("name");

    // `WhoIsToldService.getDraftMonitor`: a saved monitor is read with the caller's props, and
    // only its steps are the draft's; a new one is all the draft's.
    let (monitor, new_monitor) = if let Some(monitor_id) = saved_monitor_id {
        let saved = read_monitor_as_caller(&state, &props, &project_id, &monitor_id).await?;
        let drafted = MonitorSummary {
            on_call_policy_ids,
            monitor_steps: Some(steps.clone()),
            ..saved
        };
        (drafted, None)
    } else {
        let drafted = MonitorSummary {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            name: name.clone(),
            monitor_type: monitor_type.to_string(),
            status_page_ids: Vec::new(),
            monitor_group_ids: Vec::new(),
            on_call_policy_ids,
            monitor_steps: Some(steps.clone()),
            default_severity_id: None,
        };
        let creator = props.user_id.clone();
        let new_monitor = NewMonitor {
            description: text("description"),
            label_ids: draft_label_ids(body_map.get("labelIds")),
            creator_user_id: creator.filter(|_| is_creator_made_owner(&props)),
        };
        assert_may_create(&state, &props, &drafted, &new_monitor).await?;
        (drafted, Some(new_monitor))
    };

    let (mut result, _, _, _, _) = build_full_who_is_told_json(
        &state,
        &props,
        &project_id,
        &monitor,
        new_monitor.as_ref(),
        false,
    )
    .await?;
    if let Some(answer) = result.as_object_mut() {
        if new_monitor.is_some() {
            // One not saved yet has no ID to follow.
            answer.insert("monitorId".to_string(), json!(""));
        }
        answer.insert("monitorType".to_string(), json!(monitor_type));
        answer.insert("name".to_string(), json!(name));
    }

    Ok(json_no_cache(&result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_read_with_each_label_once_and_without_what_is_no_label() {
        let label = "6A1f0c52-93a6-4c5e-8d0b-6f7f2f2d1a10";
        let sent = json!([label, "production", 7, null, label.to_lowercase()]);
        assert_eq!(draft_label_ids(Some(&sent)), vec![label.to_lowercase()]);
        assert!(draft_label_ids(None).is_empty());
        assert!(draft_label_ids(Some(&json!("production"))).is_empty());
    }
}
