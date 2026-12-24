//! What became of a test page (`OnCallTestPageService.getResult`): where it stands, who
//! acknowledged it, by what and how fast, and for each line of its run whom it paged or why
//! nobody, with what became of every message it sent them.
//!
//! It is what the Dashboard draws the result of a test page from, and what Ask AI answers from
//! when it is asked about a test page that was sent from an answer of its own, and records one
//! on that answer by (`crate::ai_tool_reads`): who may read it is decided here, for all of them.

use super::test_page_line::{Fix, LineCode, LineNames};
use super::*;
use crate::escalation::TEST_PAGE_ANSWER_MINUTES;
use crate::incidents_api::who_was_told::log_status::{Delivery, LogKind, StatusLine};
use crate::incidents_api::{assert_record_readable_via_pg, TableAccess};
use crate::paging_feed::channels::OnCallPageChannel;
use crate::paging_feed::text::{STEP_ACKNOWLEDGED, STEP_ERROR, STEP_SKIPPED};
use crate::pg::{mask_identifier, MaskedIdentifierKind};
use crate::state::{OnCallStore, PageMessage};
use ou_db_pg::DatabaseRequestType;
use ou_schema_ir::table_permissions as ir_table_permissions;
use serde_json::Map;

/// Reading the project's Execution Logs.
const RUN_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_EXECUTION_LOG,
    DatabaseRequestType::Read,
);

/// Where a test stands, and who acknowledged it (`OnCallTestPageResultSummary`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TestPageSummary {
    execution_log_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_name: Option<String>,
    status: &'static str,
    started_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    #[serde(flatten)]
    answer: Option<TestPageAnswer>,
}

/// Who acknowledged a test, by which channel, and how long after that message went out, or after
/// the test began when no message of it keeps the answer.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TestPageAnswer {
    #[serde(skip_serializing_if = "Option::is_none")]
    acknowledged_by_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    acknowledged_channel: Option<OnCallPageChannel>,
    acknowledged_after_seconds: i64,
}

/// What became of a test (`OnCallTestPageResult`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TestPageResult {
    #[serde(flatten)]
    summary: TestPageSummary,
    kind: &'static str,
    record_kind: String,
    /// Empty once the severity is gone.
    severity_name: String,
    walks_escalation: bool,
    status_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_message_code: Option<LineCode>,
    steps: Vec<Step>,
}

/// One line of its run (`OnCallTestPageStep`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    level_order: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    level_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    schedule_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    covering_for_name: Option<String>,
    status: &'static str,
    status_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_message_code: Option<LineCode>,
    deliveries: Vec<Message>,
}

/// One message it sent (`OnCallTestPageDelivery`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    id: String,
    channel: Option<OnCallPageChannel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    status: MessageStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    log_status: Option<LogReading>,
    status_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_message_code: Option<LineCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<Fix>,
    can_acknowledge: bool,
    sent_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    acknowledged_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum MessageStatus {
    /// Its person acknowledged the test from it.
    Acknowledged,
    #[serde(untagged)]
    Is(Delivery),
}

/// What the log of a message says of it, as the Dashboard draws the log
/// (`NotificationLogStatusReading`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct LogReading {
    kind: LogKind,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<StatusLine>,
}

/// The names of whom and what a run paged.
#[derive(Debug, Default)]
struct Names {
    people: HashMap<String, String>,
    levels: HashMap<String, String>,
    teams: HashMap<String, String>,
    schedules: HashMap<String, String>,
}

impl Names {
    /// The names of all that `run` and `lines`, its own, tell of.
    async fn read(
        store: &dyn OnCallStore,
        run: &ExecutionLogRecord,
        lines: &[ExecutionLogTimelineRecord],
    ) -> Result<Self, DomainError> {
        let mut names = Self::default();
        let people = lines
            .iter()
            .flat_map(|line| [&line.alerted_user_id, &line.overrided_by_user_id])
            .chain([&run.acknowledged_by_user_id]);
        names.people = names_of_people(store, people.map(Option::as_deref)).await;
        if is_of_policy(run) {
            names.levels = store
                .list_escalation_rules(&run.on_call_duty_policy_id)
                .await?
                .into_iter()
                .map(|level| (level.id.to_lowercase(), level.name))
                .collect();
        }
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

    /// Whoever has `id`; by the id itself when their account is gone.
    fn person(&self, id: Option<&String>) -> Option<String> {
        name_in(&self.people, id).or_else(|| id.cloned())
    }
}

/// The ids among `ids`, each once.
fn distinct<'a>(ids: impl Iterator<Item = Option<&'a str>>) -> BTreeSet<String> {
    ids.flatten().map(str::to_lowercase).collect()
}

/// What `people` are called, those who left the project since too. Whoever's name cannot be read
/// is called by their id: the result still says how their messages stand.
pub(super) async fn names_of_people<'a>(
    store: &dyn OnCallStore,
    people: impl Iterator<Item = Option<&'a str>>,
) -> HashMap<String, String> {
    let people = Vec::from_iter(distinct(people));
    let read = store.read_people(&people).await.unwrap_or_else(|error| {
        tracing::warn!(%error, "Could not read the names of the people of a test page");
        HashMap::new()
    });
    read.into_iter()
        .filter_map(|(id, person)| Some((id.to_lowercase(), person.name?)))
        .collect()
}

fn name_in(names: &HashMap<String, String>, id: Option<&String>) -> Option<String> {
    names
        .get(&id?.to_lowercase())
        .filter(|name| !name.trim().is_empty())
        .cloned()
}

fn is_of_policy(run: &ExecutionLogRecord) -> bool {
    !run.on_call_duty_policy_id.trim().is_empty()
}

/// Whether `run` is acknowledged, still pages, failed or is over (`OnCallTestPageStatus`).
fn status_of(run: &ExecutionLogRecord) -> &'static str {
    if run.acknowledged_at.is_some() {
        return "Acknowledged";
    }
    match run.status {
        OnCallDutyPolicyStatus::Scheduled
        | OnCallDutyPolicyStatus::Started
        | OnCallDutyPolicyStatus::Executing
        | OnCallDutyPolicyStatus::Waiting => "Paging",
        OnCallDutyPolicyStatus::Error => "Failed",
        OnCallDutyPolicyStatus::ExecutionCompleted
        | OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified => "Ended",
    }
}

/// The message from which whoever acknowledged `run` did so first.
fn answered_message<'a>(
    run: &ExecutionLogRecord,
    messages: &'a [PageMessage],
) -> Option<&'a PageMessage> {
    let by = run.acknowledged_by_user_id.as_deref();
    messages
        .iter()
        .filter(|message| message.acknowledged_at.is_some())
        .filter(|message| by.is_none_or(|by| by.eq_ignore_ascii_case(&message.user_id)))
        .min_by_key(|message| message.acknowledged_at)
}

impl TestPageSummary {
    /// Where `run` stands, whose pages sent `messages` and whose people are called `people`.
    pub(super) async fn of(
        state: &IncidentsDomainState,
        run: &ExecutionLogRecord,
        messages: &[PageMessage],
        people: &HashMap<String, String>,
    ) -> Result<Self, DomainError> {
        let store = &state.oncall_store;
        let policy_id = is_of_policy(run).then(|| run.on_call_duty_policy_id.clone());
        let policy_name = match &policy_id {
            Some(id) => store.get_policy(id).await?.map(|policy| policy.name),
            None => None,
        };
        let answer = run.acknowledged_at.map(|at| {
            let from = answered_message(run, messages);
            let sent_at = from.map_or(run.created_at, |message| message.created_at);
            let waited = (at - sent_at).num_milliseconds().max(0);
            TestPageAnswer {
                acknowledged_by_name: name_in(people, run.acknowledged_by_user_id.as_ref()),
                acknowledged_channel: from.and_then(|message| message.channel),
                acknowledged_after_seconds: (waited + 500) / 1000,
            }
        });
        Ok(Self {
            execution_log_id: run.id.clone(),
            policy_id,
            policy_name,
            status: status_of(run),
            started_at: run.created_at,
            ends_at: run.created_at + Duration::minutes(TEST_PAGE_ANSWER_MINUTES),
            answer,
        })
    }
}

/// What the project calls the severity that `run` stands in for; empty once it is gone.
pub(super) async fn severity_name_of(
    state: &IncidentsDomainState,
    run: &ExecutionLogRecord,
) -> Result<String, DomainError> {
    let Some(severity) = run.test_page_severity_id.as_deref() else {
        return Ok(String::new());
    };
    let name = state
        .incidents_store
        .find_project_severity(&run.project_id, record_kind_of(run), severity)
        .await?;
    Ok(name.unwrap_or_default())
}

/// What `run` stands in for: `Incident` or `Alert`.
pub(super) fn record_kind_of(run: &ExecutionLogRecord) -> &str {
    run.test_page_record_kind
        .as_deref()
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .unwrap_or("Incident")
}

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
    let messages = store.list_page_messages(&run).await?;
    let lines = store.list_execution_log_timelines(&run.id).await?;
    let is_reader = |id: Option<&str>| id.is_some_and(|id| id.eq_ignore_ascii_case(&user_id));
    let sent_it = is_reader(run.started_by_user_id.as_deref());
    let was_paged = messages
        .iter()
        .any(|message| is_reader(Some(&message.user_id)))
        || lines
            .iter()
            .any(|line| is_reader(line.alerted_user_id.as_deref()));
    if !sent_it && !was_paged {
        assert_finds_run(state, props, &project_id, &run.id).await?;
    }

    let names = Names::read(store, &run, &lines).await?;
    let result = TestPageResult {
        summary: TestPageSummary::of(state, &run, &messages, &names.people).await?,
        kind: kind_of(&run, &lines),
        record_kind: record_kind_of(&run).to_string(),
        severity_name: severity_name_of(state, &run).await?,
        walks_escalation: run.walks_escalation,
        status_message_code: LineCode::of_run(&run.status_message),
        steps: steps_of(&lines, &messages, &names, &user_id),
        status_message: run.status_message,
    };
    let Value::Object(result) = json!(result) else {
        return Err(no_test_page());
    };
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

/// Whom a test was for: a policy's levels, whoever sent it, or a member
/// (`OnCallTestPageKind`).
fn kind_of(run: &ExecutionLogRecord, lines: &[ExecutionLogTimelineRecord]) -> &'static str {
    let sender = run.started_by_user_id.as_deref();
    let is_for_somebody_else = lines
        .iter()
        .filter_map(|line| line.alerted_user_id.as_deref())
        .any(|user| !sender.is_some_and(|sender| sender.eq_ignore_ascii_case(user)));
    if is_of_policy(run) {
        "Policy"
    } else if is_for_somebody_else {
        "Member"
    } else {
        "Self"
    }
}

/// The `lines` of a run, each with the `messages` it sent, for `reader`.
fn steps_of(
    lines: &[ExecutionLogTimelineRecord],
    messages: &[PageMessage],
    names: &Names,
    reader: &str,
) -> Vec<Step> {
    let of_line = |line: &ExecutionLogTimelineRecord| {
        let deliveries = messages
            .iter()
            .filter(|message| message.line_id.as_ref() == Some(&line.id))
            .map(|message| Message::of(message, reader))
            .collect();
        step_of(line, names, deliveries)
    };
    lines.iter().map(of_line).collect()
}

/// `OnCallTestPageStepStatus`.
fn step_status(status: &str) -> &'static str {
    match status {
        STEP_ACKNOWLEDGED => "Acknowledged",
        STEP_SKIPPED => "Skipped",
        STEP_ERROR => "Failed",
        _ => "Paged",
    }
}

fn step_of(line: &ExecutionLogTimelineRecord, names: &Names, deliveries: Vec<Message>) -> Step {
    let of_line = LineNames {
        user: name_in(&names.people, line.alerted_user_id.as_ref()),
        team: name_in(&names.teams, line.team_id.as_ref()),
        schedule: name_in(&names.schedules, line.schedule_id.as_ref()),
    };
    Step {
        id: line.id.clone(),
        level_order: line.escalation_rule_order.filter(|order| *order > 0),
        level_name: name_in(&names.levels, line.escalation_rule_id.as_ref()),
        user_id: line.alerted_user_id.clone(),
        user_name: names.person(line.alerted_user_id.as_ref()),
        team_name: of_line.team.clone(),
        schedule_name: of_line.schedule.clone(),
        covering_for_name: names.person(line.overrided_by_user_id.as_ref()),
        status: step_status(&line.status),
        status_message: line.status_message.clone(),
        status_message_code: LineCode::of_step(&line.status_message, of_line),
        deliveries,
    }
}

impl Message {
    /// What became of `message`, for `reader`: by its log where that says more than it does
    /// (`toDelivery`).
    fn of(message: &PageMessage, reader: &str) -> Self {
        let is_acknowledged = message.acknowledged_at.is_some() || message.status == "Acknowledged";
        let log_status = LogReading::of(message);
        let status = match &log_status {
            _ if is_acknowledged => MessageStatus::Acknowledged,
            Some(log) => MessageStatus::Is(Delivery::of(log.kind, &log.status, log.line)),
            None => MessageStatus::Is(match message.status.as_str() {
                "Error" | "Skipped" => Delivery::Failed,
                "Not Answered" => Delivery::NotAnswered,
                "Sent" | "Passed On" => Delivery::Sent,
                _ => Delivery::Sending,
            }),
        };
        let line = message.status_message.as_deref().unwrap_or_default();
        let did_not_go_out = matches!(message.status.as_str(), "Error" | "Skipped");
        let is_failed = status == MessageStatus::Is(Delivery::Failed);
        let error_code = message
            .log
            .as_ref()
            .and_then(|log| log.error_code.as_deref());
        let (address, line_shown) = shown_to(reader, message, line);
        Self {
            id: message.id.clone(),
            channel: message.channel,
            address,
            status,
            log_status,
            status_message_code: message
                .channel
                .and_then(|channel| LineCode::of_message(line, channel)),
            status_message: line_shown,
            error_code: error_code
                .map(str::trim)
                .filter(|code| is_failed && !code.is_empty())
                .map(str::to_string),
            fix: Fix::of(line).filter(|_| did_not_go_out),
            can_acknowledge: message
                .channel
                .is_some_and(|channel| can_acknowledge_test_page_channel(channel.as_str())),
            sent_at: message.created_at,
            acknowledged_at: message.acknowledged_at,
        }
    }
}

/// Where `message` goes and its `line`, for `reader`: somebody else's address as On-Call
/// Readiness shows it.
fn shown_to(reader: &str, message: &PageMessage, line: &str) -> (Option<String>, String) {
    let address = message
        .address
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if address.is_empty() {
        return (None, line.to_string());
    }
    let kind = match message.channel {
        Some(OnCallPageChannel::Email) => MaskedIdentifierKind::Email,
        Some(OnCallPageChannel::Call | OnCallPageChannel::Sms | OnCallPageChannel::WhatsApp) => {
            MaskedIdentifierKind::Phone
        }
        _ => MaskedIdentifierKind::Handle,
    };
    let is_nobodys_own = message.channel == Some(OnCallPageChannel::CustomChannel);
    if is_nobodys_own || message.user_id.eq_ignore_ascii_case(reader) {
        return (Some(address.to_string()), line.to_string());
    }
    let masked = mask_identifier(Some(address), kind);
    let line = line.replace(address, &masked);
    (Some(masked), line)
}

impl LogReading {
    /// What the log of `message` says: its own where one was read, else what a message that went
    /// out says of its log for certain, on the channels whose provider tells nothing more after
    /// it took it (`readPageNotificationLogStatus`).
    fn of(message: &PageMessage) -> Option<Self> {
        use OnCallPageChannel::{
            Call, CustomChannel, Email, Mattermost, MicrosoftTeams, Push, Slack, Sms, Telegram,
            Webhook, WhatsApp,
        };
        let channel = message.channel?;
        if let Some(log) = &message.log {
            let kind = match channel {
                Call => LogKind::Call,
                WhatsApp => LogKind::WhatsApp,
                _ => LogKind::Sms,
            };
            return Some(Self {
                kind,
                line: StatusLine::of(kind, &log.status, log.status_message.as_deref()),
                status: log.status.clone(),
            });
        }
        let (kind, status) = match channel {
            _ if message.status != "Sent" => return None,
            Email => (LogKind::Email, "Success"),
            Push => (LogKind::Push, "Success"),
            Telegram => (LogKind::Telegram, "Sent"),
            Slack | MicrosoftTeams | Mattermost => (LogKind::Workspace, "Success"),
            Webhook => (LogKind::Webhook, "Success"),
            Call | Sms | WhatsApp | CustomChannel => return None,
        };
        Some(Self {
            kind,
            status: status.to_string(),
            line: None,
        })
    }
}
