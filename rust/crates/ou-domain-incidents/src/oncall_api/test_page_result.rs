//! What became of a test page (`OnCallTestPageService.getResult`): whom it paged on each level
//! and through what, each message it sent them and how that one stands, and who acknowledged
//! it, from where and how fast.
//!
//! It is what the Dashboard draws the result of a test page from, and what Ask AI answers from
//! when it is asked about a test page that was sent from an answer of its own, and records one
//! on that answer by (`crate::ai_tool_reads`): who may read it is decided here, for all of them.

use super::*;
use crate::incidents_api::{assert_record_readable_via_pg, TableAccess};
use crate::state::OnCallStore;
use ou_db_pg::DatabaseRequestType;
use ou_schema_ir::table_permissions as ir_table_permissions;
use serde_json::Map;

/// Reading the project's Execution Logs.
const RUN_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_EXECUTION_LOG,
    DatabaseRequestType::Read,
);

/// `GET /on-call-test-page/result/:executionLogId`: what became of a test page, for a
/// signed-in member (`OnCallTestPageAPI.ts`).
pub(super) async fn test_page_result(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(execution_log_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let result = read_test_page_result(&state, &props, &execution_log_id).await?;
    Ok(json_no_cache(&Value::Object(result)))
}

/// What became of the test page whose run is `execution_log_id`, as it stands now, for the
/// signed-in member that `props` are. A run that is not a test page of their project is no test
/// page at all (`OnCallTestPageService.getResult`); it is read by who sent it, who it paged, and
/// who finds the run in the project's Execution Logs ([`assert_finds_run`]).
pub(crate) async fn read_test_page_result(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    execution_log_id: &str,
) -> Result<Map<String, Value>, DomainError> {
    let (project_id, user_id) = assert_authenticated_project_member(props)?;
    let run_id = parse_uuid(execution_log_id, "executionLogId is required.")?;
    let store = state.oncall_store.as_ref();
    let run = store
        .get_execution_log(&run_id)
        .await?
        .filter(|run| run.project_id.eq_ignore_ascii_case(&project_id) && run.is_test_page)
        .ok_or_else(no_test_page)?;
    let pages = store.list_pages_of_run(&run.id).await?;
    let lines = store.list_execution_log_timelines(&run.id).await?;
    let is_reader = |id: Option<&str>| is_same_id(id, Some(&user_id));
    let sent_it = is_reader(run.started_by_user_id.as_deref());
    let was_paged = pages.iter().any(|page| is_reader(Some(&page.user_id)))
        || lines
            .iter()
            .any(|line| is_reader(line.alerted_user_id.as_deref()));
    if !sent_it && !was_paged {
        assert_finds_run(state, props, &project_id, &run.id).await?;
    }

    let messages = store.list_notifications_of_run(&run.id).await?;
    let names = Names::of(store, &run, &lines).await?;
    let steps: Vec<Value> = lines
        .iter()
        .map(|line| {
            let deliveries: Vec<Value> = messages
                .iter()
                .filter(|message| line_of(message, &pages, &lines) == Some(line.id.as_str()))
                .map(delivery_of)
                .collect();
            step_of(line, deliveries, &names)
        })
        .collect();

    let record_kind = run
        .test_page_record_kind
        .as_deref()
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .unwrap_or("Incident");
    let severity_name = match run.test_page_severity_id.as_deref() {
        Some(severity) => {
            state
                .incidents_store
                .find_project_severity(&project_id, record_kind, severity)
                .await?
        }
        None => None,
    }
    .unwrap_or_else(|| "Critical".to_string());

    let mut result = Map::new();
    result.insert("executionLogId".to_string(), json!(run.id));
    result.insert("kind".to_string(), json!(kind_of(&run, &lines)));
    if is_of_policy(&run) {
        result.insert("policyId".to_string(), json!(run.on_call_duty_policy_id));
    }
    if let Some(name) = &names.policy {
        result.insert("policyName".to_string(), json!(name));
    }
    result.insert("recordKind".to_string(), json!(record_kind));
    result.insert("severityName".to_string(), json!(severity_name));
    result.insert("walksEscalation".to_string(), json!(run.walks_escalation));
    result.insert("status".to_string(), json!(test_page_status_of(&run)));
    result.insert("statusMessage".to_string(), json!(run.status_message));
    result.insert("startedAt".to_string(), json!(run.created_at));
    result.insert(
        "endsAt".to_string(),
        json!(run.created_at + Duration::minutes(15)),
    );
    result.append(&mut acknowledgement_of(&run, &messages, &names));
    result.insert("steps".to_string(), Value::Array(steps));
    // Compat keys for legacy Rust callers/tests.
    result.insert("executionLog".to_string(), json!(run));
    result.insert("timelines".to_string(), json!(lines));
    Ok(result)
}

/// What whoever has no such test page to read is answered.
fn no_test_page() -> DomainError {
    DomainError::BadData("Test page not found.".to_string())
}

/// Refuses whoever does not find the run in the project's Execution Logs. A run follows its
/// policy there: a role limited to labels or to Owned finds the runs of the policies it reaches,
/// and a block with a label takes away those of the policies that carry it. To them a run they do
/// not find is no test page; whoever may read no run at all is told that they may not.
async fn assert_finds_run(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    run_id: &str,
) -> Result<(), DomainError> {
    if !RUN_READ.is_held(props, project_id) {
        return Err(DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()));
    }
    let table = RUN_READ.model.table_name;
    assert_record_readable_via_pg(state, props, project_id, table, run_id, no_test_page).await
}

/// Whether a test was a policy's own, and not one to a person.
fn is_of_policy(run: &ExecutionLogRecord) -> bool {
    !run.on_call_duty_policy_id.trim().is_empty()
}

/// Whom a test was for (`getKindOf`): a policy, another member, or, when it paged nobody else,
/// whoever sent it.
fn kind_of(run: &ExecutionLogRecord, lines: &[ExecutionLogTimelineRecord]) -> &'static str {
    let sender = run.started_by_user_id.as_deref();
    let paged_somebody_else = lines
        .iter()
        .filter(|line| line.alerted_user_id.is_some())
        .any(|line| !is_same_id(line.alerted_user_id.as_deref(), sender));
    if is_of_policy(run) {
        "Policy"
    } else if paged_somebody_else {
        "Member"
    } else {
        "Self"
    }
}

/// Whether two ids are one, or neither is there.
fn is_same_id(one: Option<&str>, other: Option<&str>) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => one.eq_ignore_ascii_case(other),
        (None, None) => true,
        _ => false,
    }
}

/// The names a result is told with.
#[derive(Debug, Default)]
struct Names {
    /// The policy's.
    policy: Option<String>,
    /// Its levels', by the id of each.
    levels: HashMap<String, String>,
    /// The people's, by the id of each.
    people: HashMap<String, String>,
    /// The teams' people were paged through, by the id of each.
    teams: HashMap<String, String>,
    /// The schedules' people were paged through, by the id of each.
    schedules: HashMap<String, String>,
}

impl Names {
    /// The names of all that `run` and `lines`, its own, tell of.
    async fn of(
        store: &dyn OnCallStore,
        run: &ExecutionLogRecord,
        lines: &[ExecutionLogTimelineRecord],
    ) -> Result<Self, DomainError> {
        let mut names = Self::default();
        if is_of_policy(run) {
            let policy_id = &run.on_call_duty_policy_id;
            names.policy = store.get_policy(policy_id).await?.map(|policy| policy.name);
            names.levels = store
                .list_escalation_rules(policy_id)
                .await?
                .into_iter()
                .map(|level| (level.id.to_lowercase(), level.name))
                .collect();
        }
        let people: BTreeSet<String> = lines
            .iter()
            .flat_map(|line| [&line.alerted_user_id, &line.overrided_by_user_id])
            .chain([&run.acknowledged_by_user_id])
            .flatten()
            .map(|id| id.to_lowercase())
            .collect();
        // A person whose name cannot be read is called by their id: the result still says how
        // their messages stand.
        names.people = store
            .resolve_user_profiles(&run.project_id, &Vec::from_iter(people))
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(id, person)| Some((id.to_lowercase(), person.name.or(person.email)?)))
            .collect();
        for id in distinct(lines.iter().map(|line| line.team_id.as_deref())) {
            if let Some(team) = store.get_team(&id).await? {
                names.teams.insert(id, team.name);
            }
        }
        for id in distinct(lines.iter().map(|line| line.schedule_id.as_deref())) {
            if let Some(schedule) = store.get_schedule(&id).await? {
                names.schedules.insert(id, schedule.name);
            }
        }
        Ok(names)
    }
}

/// The ids among `ids`, each once.
fn distinct<'a>(ids: impl Iterator<Item = Option<&'a str>>) -> BTreeSet<String> {
    ids.flatten().map(str::to_lowercase).collect()
}

/// The name of `id` among `names`.
fn name_of(names: &HashMap<String, String>, id: Option<&str>) -> Option<String> {
    names.get(&id?.to_lowercase()).cloned()
}

/// The line of the run that a message was sent for: the one that paged its person when its page
/// was written, the newest then - somebody who is on two levels is paged by each - or, when that
/// cannot be told, the first about them.
fn line_of<'a>(
    message: &UserOnCallLogTimelineRecord,
    pages: &[UserOnCallLogRecord],
    lines: &'a [ExecutionLogTimelineRecord],
) -> Option<&'a str> {
    let mut about_them = lines
        .iter()
        .filter(|line| is_same_id(line.alerted_user_id.as_deref(), Some(&message.user_id)));
    let first = about_them.clone().next();
    let page = pages
        .iter()
        .find(|page| page.id.eq_ignore_ascii_case(&message.user_on_call_log_id));
    page.and_then(|page| {
        about_them.rfind(|line| {
            line.created_at <= page.created_at
                && is_same_id(
                    line.escalation_rule_id.as_deref(),
                    page.escalation_rule_id.as_deref(),
                )
        })
    })
    .or(first)
    .map(|line| line.id.as_str())
}

/// One line of a test, as its result shows it (`toStep`), with the messages it sent.
fn step_of(line: &ExecutionLogTimelineRecord, deliveries: Vec<Value>, names: &Names) -> Value {
    let status = match line.status.as_str() {
        "Successfully Acknowledged" => "Acknowledged",
        "Skipped" => "Skipped",
        "Error" => "Failed",
        _ => "Paged",
    };
    let person = line.alerted_user_id.as_deref();
    let mut step = Map::new();
    step.insert("id".to_string(), json!(line.id));
    if let Some(order) = line.escalation_rule_order {
        step.insert("levelOrder".to_string(), json!(order));
    }
    for (key, value) in [
        (
            "levelName",
            name_of(&names.levels, line.escalation_rule_id.as_deref()),
        ),
        ("userId", line.alerted_user_id.clone()),
        (
            "userName",
            name_of(&names.people, person).or_else(|| person.map(str::to_string)),
        ),
        ("teamName", name_of(&names.teams, line.team_id.as_deref())),
        (
            "scheduleName",
            name_of(&names.schedules, line.schedule_id.as_deref()),
        ),
        (
            "coveringForName",
            name_of(&names.people, line.overrided_by_user_id.as_deref()),
        ),
    ] {
        if let Some(value) = value {
            step.insert(key.to_string(), Value::String(value));
        }
    }
    step.insert("status".to_string(), json!(status));
    step.insert("statusMessage".to_string(), json!(line.status_message));
    step.insert("deliveries".to_string(), Value::Array(deliveries));
    Value::Object(step)
}

/// One message of a test, as its result shows it (`toDelivery`).
fn delivery_of(message: &UserOnCallLogTimelineRecord) -> Value {
    let is = |status: &str| message.status.eq_ignore_ascii_case(status);
    let status = if message.acknowledged_at.is_some() || is("Acknowledged") {
        "Acknowledged"
    } else if is("Error") || is("Skipped") {
        "Failed"
    } else if is("Not Answered") {
        "Not Answered"
    } else if is("Sent") || is("Passed On") {
        "Sent"
    } else {
        "Sending"
    };
    let channel = canonical_page_channel(&message.channel);
    json!({
        "id": message.id,
        "channel": channel,
        "status": status,
        "statusMessage": message.status_message,
        "canAcknowledge": channel.is_some_and(can_acknowledge_test_page_channel),
        "sentAt": message.created_at,
        "acknowledgedAt": message.acknowledged_at,
    })
}

/// Who acknowledged a test, from where and how fast (`getAcknowledgement`): the channel of the
/// message they first acknowledged it from, and how long after that message went out - or after
/// the test began, when no message of it keeps the answer.
fn acknowledgement_of(
    run: &ExecutionLogRecord,
    messages: &[UserOnCallLogTimelineRecord],
    names: &Names,
) -> Map<String, Value> {
    let mut said = Map::new();
    let by = run.acknowledged_by_user_id.as_deref();
    if let Some(name) = name_of(&names.people, by) {
        said.insert("acknowledgedByName".to_string(), json!(name));
    }
    let Some(at) = run.acknowledged_at else {
        return said;
    };
    let from = messages
        .iter()
        .filter(|message| {
            message.acknowledged_at.is_some()
                && (by.is_none() || is_same_id(by, Some(&message.user_id)))
        })
        .min_by_key(|message| message.acknowledged_at);
    if let Some(channel) = from.and_then(|message| canonical_page_channel(&message.channel)) {
        said.insert("acknowledgedChannel".to_string(), json!(channel));
    }
    let since = from.map_or(run.created_at, |message| message.created_at);
    said.insert(
        "acknowledgedAfterSeconds".to_string(),
        json!((at - since).num_seconds().max(0)),
    );
    said
}
