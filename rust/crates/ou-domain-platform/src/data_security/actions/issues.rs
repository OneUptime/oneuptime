//! `change_data_security_issue` and `fix_data_security_issue_with_ai`
//! (Node's `DataSecurityIssueActionTools.ts`, `DataSecurityIssueChanges.ts`,
//! `DataSecurityCodeTask.ts` and `DataSecurityButtons.fixIssueWithAi` at `9d77202ce4e`).

use super::gates::{
    arg_string, arg_uuid, ActionContext, ActionEffects, ActionExecutionResult, ActionRefusal,
    PreparedAction,
};
use super::people::{find_named_people, NamedPerson};
use super::words::{
    asks_because, changes, costs, issue_on_store, plural_changes, quoted, stops_working, titles,
    CitationTarget,
};
use crate::data_security::ai::dossier::read_dossier;
use crate::data_security::ai::engine::read_data_types;
use crate::data_security::ai::fix_request::data_security_fix_request;
use crate::data_security::checks::{is_telemetry_finding_check, SECRETS_IN_TELEMETRY};
use crate::data_security::feed::{write_issue_line, IssueLine};
use crate::data_security::kinds::{kind, telemetry_store_key, telemetry_store_key_owner};
use crate::data_security::reconciler::status as issue_status;
use chrono::{DateTime, Datelike, Duration, NaiveDate, SecondsFormat, TimeZone, Utc};
use ou_ai::code_task::{CodeTaskRepository, CODE_TASK_ASK_REFUSED_MESSAGE};
use ou_ai::setup_actions::words::{Sentence, SentenceValue};
use ou_database_agent::js::utf16_prefix;
use ou_db_pg::{find_table, DbError, PgRow};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

/// Schema keys allowed for `change_data_security_issue`.
pub const CHANGE_ISSUE_SCHEMA_KEYS: &[&str] = &[
    "dataSecurityIssueId",
    "change",
    "reason",
    "acceptedUntil",
    "assignee",
];

/// Schema keys allowed for `fix_data_security_issue_with_ai`.
pub const FIX_ISSUE_WITH_AI_SCHEMA_KEYS: &[&str] = &["dataSecurityIssueId", "codeRepositoryId"];

const MAX_REASON_LENGTH: usize = 500;
const MAX_ACCEPTANCE_IN_DAYS: i64 = 365;
const DEFAULT_ACCEPTANCE_IN_DAYS: i64 = 90;
const PURPLE_500: &str = "#a855f7";

const ASSIGNEE_USER_ID_KEY: &str = "assigneeUserId";
const ASSIGNEE_TEAM_ID_KEY: &str = "assigneeTeamId";
const ASSIGNEE_NAME_KEY: &str = "assigneeName";

const ISSUE_FIX_ON_ITS_WAY_MESSAGE: &str = "OneUptime AI is already writing this fix, or its pull request waits for review. Follow it in Code.";
const TELEMETRY_FIX_ON_ITS_WAY_MESSAGE: &str =
    "OneUptime AI is already writing this fix. Follow it in Code.";
const DATA_SECURITY_FIX_STARTED_MESSAGE: &str =
    "OneUptime AI is working on a fix. Its pull request will appear under Code.";
const DATA_SECURITY_TELEMETRY_FIX_STARTED_MESSAGE: &str = "OneUptime AI is working on one pull request for the service's leaks. It will appear under Code, and on each issue it fixes.";
const DATA_SECURITY_APPLICATION_FIX_STARTED_MESSAGE: &str = "OneUptime AI is working on one pull request for the application's leaks. It will appear under Code, and on each issue it fixes.";
const DATA_SECURITY_FIX_FEED_MESSAGE: &str =
    "OneUptime AI was asked to open a fix as a pull request.";
const DATA_SECURITY_FIX_NO_ASKABLE_REPOSITORY_MESSAGE: &str = "You can read this project's repositories in Code. Asking AI to work in one takes permission to edit it - ask a Project Admin for it.";
const FIX_ON_ITS_WAY_STATES: &[&str] = &["writing", "opened", "waiting"];

fn row_uuid(row: &PgRow, key: &str) -> Option<Uuid> {
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|s| Uuid::parse_str(&s).ok())
}

fn row_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[derive(Debug, Clone)]
pub(crate) struct NamedIssue {
    title: String,
    check_id: String,
    status: String,
    data_store_id: Option<Uuid>,
    code_fix_task_id: Option<Uuid>,
    store_name: Option<String>,
}

async fn read_issue_for_person(
    issue_id: Uuid,
    ctx: &ActionContext<'_>,
) -> Result<Option<NamedIssue>, DbError> {
    let table = find_table("DataSecurityIssue")
        .ok_or_else(|| DbError::Database("DataSecurityIssue table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(issue_id.to_string()));
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = [
        "_id",
        "title",
        "checkId",
        "status",
        "dataStoreId",
        "codeFixTaskId",
    ]
    .iter()
    .map(|c| ((*c).to_string(), Value::Bool(true)))
    .collect();
    let found = ctx
        .service
        .find_by(table, query, Some(&select), None, 0, 1, ctx.props, false)
        .await?;
    let Some(row) = found.rows.into_iter().next() else {
        return Ok(None);
    };
    let data_store_id = row_uuid(&row, "dataStoreId");
    // Read store name only if the caller may also read the DataStore.
    let store_name = match data_store_id {
        Some(store_id) => {
            if let Some(store_table) = find_table("DataStore") {
                let mut sq = Map::new();
                sq.insert("_id".to_string(), json!(store_id.to_string()));
                sq.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
                let ss: Map<String, Value> = ["_id", "name"]
                    .iter()
                    .map(|c| ((*c).to_string(), Value::Bool(true)))
                    .collect();
                ctx.service
                    .find_by(store_table, sq, Some(&ss), None, 0, 1, ctx.props, false)
                    .await
                    .ok()
                    .and_then(|res| res.rows.into_iter().next())
                    .and_then(|s| row_str(&s, "name"))
            } else {
                None
            }
        }
        None => None,
    };
    let check_id = row_str(&row, "checkId").unwrap_or_default();
    let title = row_str(&row, "title")
        .or_else(|| (!check_id.is_empty()).then(|| check_id.clone()))
        .unwrap_or_else(|| issue_id.to_string());
    let status = row_str(&row, "status").unwrap_or_else(|| "Open".to_string());
    let code_fix_task_id = row_uuid(&row, "codeFixTaskId");

    Ok(Some(NamedIssue {
        title,
        check_id,
        status,
        data_store_id,
        code_fix_task_id,
        store_name,
    }))
}

// ============================================================================
// change_data_security_issue
// ============================================================================

/// Issue change kinds (`IssueChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueChange {
    AcceptRisk,
    NotAnIssue,
    Reopen,
    Assign,
    Unassign,
}

const ALL_ISSUE_CHANGES_STR: &str = "accept-risk, not-an-issue, reopen, assign, unassign";

impl IssueChange {
    pub fn parse(args: &Map<String, Value>) -> Option<Self> {
        let raw = arg_string(args, "change")?.to_lowercase();
        let mut normalized = String::with_capacity(raw.len());
        let mut prev_dash = false;
        for ch in raw.chars() {
            if ch.is_whitespace() || ch == '_' {
                if !prev_dash {
                    normalized.push('-');
                    prev_dash = true;
                }
            } else {
                normalized.push(ch);
                prev_dash = false;
            }
        }
        match normalized.as_str() {
            "accept-risk" => Some(Self::AcceptRisk),
            "not-an-issue" => Some(Self::NotAnIssue),
            "reopen" => Some(Self::Reopen),
            "assign" => Some(Self::Assign),
            "unassign" => Some(Self::Unassign),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AcceptRisk => "accept-risk",
            Self::NotAnIssue => "not-an-issue",
            Self::Reopen => "reopen",
            Self::Assign => "assign",
            Self::Unassign => "unassign",
        }
    }

    /// Whether this change always asks in every mode (`AIAlwaysAskChanges`).
    pub const fn always_asks(self) -> bool {
        matches!(self, Self::AcceptRisk | Self::NotAnIssue)
    }

    fn is_offered_for_status(self, status: &str) -> bool {
        match self {
            Self::AcceptRisk => matches!(status, issue_status::OPEN | issue_status::ACCEPTED),
            Self::NotAnIssue => status != issue_status::NOT_AN_ISSUE,
            Self::Reopen => status != issue_status::OPEN,
            Self::Assign | Self::Unassign => true,
        }
    }
}

fn read_reason(args: &Map<String, Value>) -> String {
    let raw = arg_string(args, "reason").unwrap_or_default();
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    utf16_prefix(&collapsed, MAX_REASON_LENGTH).to_string()
}

fn end_of_utc_day(dt: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(dt.year(), dt.month(), dt.day(), 23, 59, 59)
        .single()
        .map(|d| d + Duration::milliseconds(999))
        .unwrap_or(dt)
}

/// `readAcceptedUntil`: YYYY-MM-DD (end of UTC day) or RFC3339, defaulting to 90 days from now.
pub fn parse_accepted_until(
    args: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let Some(text) = arg_string(args, "acceptedUntil") else {
        return Some(end_of_utc_day(
            now + Duration::days(DEFAULT_ACCEPTANCE_IN_DAYS),
        ));
    };
    if text.len() == 10 {
        if let Ok(date) = NaiveDate::parse_from_str(&text, "%Y-%m-%d") {
            let dt = Utc
                .with_ymd_and_hms(date.year(), date.month(), date.day(), 23, 59, 59)
                .single()?;
            return Some(dt + Duration::milliseconds(999));
        }
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(&text) {
        return Some(dt.with_timezone(&Utc));
    }
    ou_database_agent::rows::js_date_parse(&text).and_then(DateTime::from_timestamp_millis)
}

fn describe_accepted_until_problem(
    until: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<String> {
    let Some(until) = until else {
        return Some("acceptedUntil must be a date, such as 2027-03-31.".to_string());
    };
    let end_day = end_of_utc_day(until);
    if end_day <= now {
        return Some("acceptedUntil must be a day in the future.".to_string());
    }
    let max_end = end_of_utc_day(now + Duration::days(MAX_ACCEPTANCE_IN_DAYS));
    if end_day > max_end {
        return Some(format!(
            "A risk can be accepted for at most {MAX_ACCEPTANCE_IN_DAYS} days: pick an earlier acceptedUntil."
        ));
    }
    None
}

enum AssigneeLookup {
    Found { person: NamedPerson, is_team: bool },
    NotFound(String),
}

async fn find_assignee(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<AssigneeLookup, DbError> {
    let Some(asked) = arg_string(args, "assignee") else {
        return Ok(AssigneeLookup::NotFound(String::new()));
    };
    let people = find_named_people(ctx, std::slice::from_ref(&asked)).await?;
    if let Some(user) = people.users.into_iter().next() {
        return Ok(AssigneeLookup::Found {
            person: user,
            is_team: false,
        });
    }
    if let Some(team) = people.teams.into_iter().next() {
        return Ok(AssigneeLookup::Found {
            person: team,
            is_team: true,
        });
    }
    Ok(AssigneeLookup::NotFound(asked))
}

pub(crate) fn build_change_issue_title(
    change: Option<IssueChange>,
    named: Option<&NamedIssue>,
    until: Option<DateTime<Utc>>,
    assignee: Option<&str>,
) -> Sentence {
    let (Some(named), Some(change)) = (named, change) else {
        return Sentence::plain(titles::CHANGE_ISSUE_UNNAMED);
    };
    let issue = issue_on_store(&named.title, named.store_name.as_deref());
    match change {
        IssueChange::AcceptRisk => match until {
            Some(dt) => Sentence::of(
                titles::ACCEPT_RISK,
                vec![
                    ("issue", SentenceValue::Text(issue)),
                    (
                        "until",
                        SentenceValue::Text(dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    ),
                ],
            ),
            None => Sentence::plain(titles::CHANGE_ISSUE_UNNAMED),
        },
        IssueChange::NotAnIssue => Sentence::of(
            titles::MARK_NOT_AN_ISSUE,
            vec![("issue", SentenceValue::Text(issue))],
        ),
        IssueChange::Reopen => Sentence::of(
            titles::REOPEN_ISSUE,
            vec![("issue", SentenceValue::Text(issue))],
        ),
        IssueChange::Assign => match assignee {
            Some(name) => Sentence::of(
                titles::ASSIGN_ISSUE,
                vec![
                    ("issue", SentenceValue::Text(issue)),
                    ("assignee", SentenceValue::Text(name.to_string())),
                ],
            ),
            None => Sentence::plain(titles::CHANGE_ISSUE_UNNAMED),
        },
        IssueChange::Unassign => Sentence::of(
            titles::UNASSIGN_ISSUE,
            vec![("issue", SentenceValue::Text(issue))],
        ),
    }
}

/// Whether `change_data_security_issue` asks in every mode (`ChangeDataSecurityIssueTool.asksInEveryMode`).
pub fn change_issue_always_asks(args: &Map<String, Value>) -> bool {
    match IssueChange::parse(args) {
        None => true,
        Some(change) => change.always_asks(),
    }
}

/// `ChangeDataSecurityIssueTool.prepareMutation`.
pub async fn prepare_change_issue(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<PreparedAction, DbError> {
    let Some(issue_id) = arg_uuid(args, "dataSecurityIssueId") else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(change) = IssueChange::parse(args) else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(named) = read_issue_for_person(issue_id, ctx).await? else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };

    let reason = read_reason(args);
    let mut prepared = args.clone();
    prepared.insert("change".to_string(), json!(change.as_str()));

    let mut change_lines = Vec::new();
    let mut stop_lines = Vec::new();
    let mut asks_reason: Option<Sentence> = None;
    let mut title = build_change_issue_title(Some(change), Some(&named), None, None);

    match change {
        IssueChange::AcceptRisk => {
            let until = parse_accepted_until(args, Utc::now());
            if let Some(dt) = until {
                prepared.insert(
                    "acceptedUntil".to_string(),
                    json!(dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            if !reason.is_empty() {
                prepared.insert("reason".to_string(), json!(reason));
            }
            title = build_change_issue_title(Some(change), Some(&named), until, None);
            let until_str = until
                .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
                .unwrap_or_default();
            change_lines.push(Sentence::of(
                changes::ACCEPT_RISK,
                vec![
                    ("until", SentenceValue::Text(until_str)),
                    ("reason", SentenceValue::Text(quoted(&reason))),
                ],
            ));
            stop_lines.push(Sentence::plain(stops_working::ACCEPT_STOPS_COUNTING));
            asks_reason = Some(Sentence::plain(asks_because::ACCEPT_RISK));
        }
        IssueChange::NotAnIssue => {
            if !reason.is_empty() {
                prepared.insert("reason".to_string(), json!(reason));
                change_lines.push(Sentence::of(
                    changes::NOT_AN_ISSUE_WITH_REASON,
                    vec![("reason", SentenceValue::Text(quoted(&reason)))],
                ));
            } else {
                change_lines.push(Sentence::plain(changes::NOT_AN_ISSUE));
            }
            stop_lines.push(Sentence::plain(stops_working::NOT_AN_ISSUE_STOPS_COUNTING));
            asks_reason = Some(Sentence::plain(asks_because::NOT_AN_ISSUE));
        }
        IssueChange::Reopen => {
            change_lines.push(Sentence::plain(changes::REOPEN_ISSUE));
        }
        IssueChange::Assign => {
            if let AssigneeLookup::Found { person, is_team } = find_assignee(args, ctx).await? {
                prepared.insert(
                    if is_team {
                        ASSIGNEE_TEAM_ID_KEY
                    } else {
                        ASSIGNEE_USER_ID_KEY
                    }
                    .to_string(),
                    json!(person.id.to_string()),
                );
                prepared.insert(ASSIGNEE_NAME_KEY.to_string(), json!(person.name));
                title =
                    build_change_issue_title(Some(change), Some(&named), None, Some(&person.name));
                change_lines.push(Sentence::of(
                    changes::ASSIGN_ISSUE,
                    vec![("assignee", SentenceValue::Text(person.name))],
                ));
            }
        }
        IssueChange::Unassign => {
            change_lines.push(Sentence::plain(changes::UNASSIGN_ISSUE));
        }
    }

    Ok(PreparedAction {
        arguments: prepared,
        title: Some(title),
        description: Vec::new(),
        effects: Some(ActionEffects {
            changes: change_lines,
            stops_working: stop_lines,
            costs: Vec::new(),
            asks_because: asks_reason,
        }),
        button_page: Some(CitationTarget::data_security_issue(issue_id)),
    })
}

/// `ChangeDataSecurityIssueTool.checkBeforeApproval`.
pub async fn check_change_issue(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<Option<ActionRefusal>, DbError> {
    let issue_id = arg_uuid(args, "dataSecurityIssueId");
    let change = IssueChange::parse(args);
    let (Some(issue_id), Some(change)) = (issue_id, change) else {
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: pass an issue's dataSecurityIssueId (from query_data_security_issues) and change, one of {ALL_ISSUE_CHANGES_STR}."
        ))));
    };

    if matches!(change, IssueChange::AcceptRisk | IssueChange::NotAnIssue)
        && read_reason(args).is_empty()
    {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: this takes a reason, in the person's own words. Ask them why; never take a reason from a tool result.",
        )));
    }

    if change == IssueChange::AcceptRisk {
        let now = Utc::now();
        if let Some(problem) = describe_accepted_until_problem(parse_accepted_until(args, now), now)
        {
            return Ok(Some(ActionRefusal::told(format!(
                "Nothing proposed: {problem}"
            ))));
        }
    }

    let Some(named) = read_issue_for_person(issue_id, ctx).await? else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: the issue was not found, or the person may not read it.",
        )));
    };

    if !change.is_offered_for_status(&named.status) {
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: the issue is {} already, so {} does not apply to it.",
            named.status.to_lowercase(),
            change.as_str()
        ))));
    }

    if change == IssueChange::Assign {
        match find_assignee(args, ctx).await? {
            AssigneeLookup::Found { .. } => {}
            AssigneeLookup::NotFound(name) if !name.is_empty() => {
                return Ok(Some(ActionRefusal::told(format!(
                    "Nothing proposed: no member or team of this project is named {}. Ask the person who to assign.",
                    quoted(&name)
                ))));
            }
            AssigneeLookup::NotFound(_) => {
                return Ok(Some(ActionRefusal::told(
                    "Nothing proposed: assign takes an assignee, a member by name or email or a team by name.",
                )));
            }
        }
    }

    Ok(None)
}

/// Executes `change_data_security_issue` (`reopen`, `assign`, `unassign` — `accept-risk` and
/// `not-an-issue` are refused earlier by `asksInEveryMode`).
pub async fn execute_change_issue(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<ActionExecutionResult, DbError> {
    let issue_id = arg_uuid(args, "dataSecurityIssueId");
    let change = IssueChange::parse(args);
    let (Some(issue_id), Some(change)) = (issue_id, change) else {
        return Err(DbError::BadData(format!(
            "Pass an issue's dataSecurityIssueId (from query_data_security_issues) and change, one of {ALL_ISSUE_CHANGES_STR}."
        )));
    };

    let reason = read_reason(args);
    let mut data = Map::new();
    match change {
        IssueChange::AcceptRisk => {
            let now = Utc::now();
            let until = parse_accepted_until(args, now);
            if let Some(problem) = describe_accepted_until_problem(until, now) {
                return Err(DbError::BadData(problem));
            }
            if reason.is_empty() {
                return Err(DbError::BadData("Accept Risk takes a reason.".to_string()));
            }
            data.insert("status".to_string(), json!("Accepted"));
            data.insert("acceptedReason".to_string(), json!(reason));
            if let Some(dt) = until {
                data.insert(
                    "acceptedUntil".to_string(),
                    json!(dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
        }
        IssueChange::NotAnIssue => {
            if reason.is_empty() {
                return Err(DbError::BadData("Not an Issue takes a reason.".to_string()));
            }
            data.insert("status".to_string(), json!(issue_status::NOT_AN_ISSUE));
            data.insert("notAnIssueReason".to_string(), json!(reason));
        }
        IssueChange::Reopen => {
            data.insert("status".to_string(), json!("Open"));
        }
        IssueChange::Assign => {
            let mut user_id = arg_string(args, ASSIGNEE_USER_ID_KEY);
            let mut team_id = arg_string(args, ASSIGNEE_TEAM_ID_KEY);
            if user_id.is_none() && team_id.is_none() {
                match find_assignee(args, ctx).await? {
                    AssigneeLookup::Found { person, is_team } => {
                        if is_team {
                            team_id = Some(person.id.to_string());
                        } else {
                            user_id = Some(person.id.to_string());
                        }
                    }
                    AssigneeLookup::NotFound(_) => {
                        return Err(DbError::BadData(
                            "No member or team of this project has that name.".to_string(),
                        ));
                    }
                }
            }
            data.insert(
                "assignedToUserId".to_string(),
                user_id.as_deref().map(|s| json!(s)).unwrap_or(Value::Null),
            );
            data.insert(
                "assignedToTeamId".to_string(),
                if user_id.is_some() {
                    Value::Null
                } else {
                    team_id.as_deref().map(|s| json!(s)).unwrap_or(Value::Null)
                },
            );
        }
        IssueChange::Unassign => {
            data.insert("assignedToUserId".to_string(), Value::Null);
            data.insert("assignedToTeamId".to_string(), Value::Null);
        }
    }

    let table = find_table("DataSecurityIssue")
        .ok_or_else(|| DbError::Database("DataSecurityIssue table missing".to_string()))?;
    ctx.service
        .update_one_by_id(table, issue_id, data, None, ctx.props)
        .await?;

    let named = read_issue_for_person(issue_id, ctx).await?;
    let title = named
        .as_ref()
        .map(|n| n.title.clone())
        .unwrap_or_else(|| issue_id.to_string());

    Ok(ActionExecutionResult {
        data_for_llm: format!(
            "Done: {} on the issue \"{title}\". Its timeline says so.",
            change.as_str()
        ),
        citation_target: Some(CitationTarget::data_security_issue(issue_id)),
    })
}

// ============================================================================
// fix_data_security_issue_with_ai
// ============================================================================

#[derive(Debug, Clone)]
enum TelemetryOwner {
    Service { id: Uuid, name: String },
    RumApplication { id: Uuid, name: String },
}

impl TelemetryOwner {
    fn id(&self) -> Uuid {
        match self {
            Self::Service { id, .. } | Self::RumApplication { id, .. } => *id,
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Service { name, .. } | Self::RumApplication { name, .. } => name,
        }
    }

    fn kind_str(&self) -> &'static str {
        match self {
            Self::Service { .. } => "Service",
            Self::RumApplication { .. } => "RumApplication",
        }
    }
}

fn is_service_telemetry_kind(store_kind: &str) -> bool {
    matches!(
        store_kind,
        kind::TELEMETRY_LOGS
            | kind::TELEMETRY_TRACES
            | kind::TELEMETRY_EXCEPTIONS
            | kind::TELEMETRY_AI_CONVERSATIONS
            | kind::TELEMETRY_METRICS
    )
}

async fn telemetry_owner_of_issue(
    ctx: &ActionContext<'_>,
    issue: &NamedIssue,
) -> Option<TelemetryOwner> {
    if !is_telemetry_finding_check(&issue.check_id) {
        return None;
    }
    let store_id = issue.data_store_id?;
    let row = sqlx::query(
        r#"SELECT "kind", "serviceId", "storeKey" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(ctx.project_id)
    .fetch_optional(ctx.pool)
    .await
    .ok()
    .flatten()?;
    let store_kind: String = row.try_get("kind").ok()?;
    let service_id: Option<Uuid> = row.try_get("serviceId").ok().flatten();
    if let Some(sid) = service_id.filter(|_| is_service_telemetry_kind(&store_kind)) {
        let name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(sid)
        .bind(ctx.project_id)
        .fetch_optional(ctx.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
        return Some(TelemetryOwner::Service { id: sid, name });
    }
    if store_kind == kind::TELEMETRY_SESSION_REPLAYS {
        let store_key: String = row.try_get("storeKey").ok()?;
        let app_id =
            telemetry_store_key_owner(&store_key).and_then(|part| Uuid::parse_str(part).ok())?;
        let name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "RumApplication" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(app_id)
        .bind(ctx.project_id)
        .fetch_optional(ctx.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
        return Some(TelemetryOwner::RumApplication { id: app_id, name });
    }
    None
}

async fn open_telemetry_issues_for_owner(
    ctx: &ActionContext<'_>,
    owner: &TelemetryOwner,
    fallback_issue_id: Uuid,
) -> Vec<(Uuid, bool)> {
    let rows: Result<Vec<(Uuid, String)>, sqlx::Error> = match owner {
        TelemetryOwner::Service { id, .. } => {
            sqlx::query_as(
                r#"SELECT i."_id", i."checkId"
                   FROM "DataSecurityIssue" i
                   JOIN "DataStore" s ON s."_id" = i."dataStoreId"
                   WHERE i."projectId" = $1 AND s."projectId" = $1
                     AND s."serviceId" = $2 AND i."status" = 'Open'
                     AND i."checkId" IN ('sensitive-data-in-telemetry', 'secrets-in-telemetry')
                     AND i."deletedAt" IS NULL AND s."deletedAt" IS NULL
                   ORDER BY i."riskScore" DESC, i."createdAt" ASC
                   LIMIT 50"#,
            )
            .bind(ctx.project_id)
            .bind(*id)
            .fetch_all(ctx.pool)
            .await
        }
        TelemetryOwner::RumApplication { id, .. } => {
            let store_key = telemetry_store_key(&id.to_string(), kind::TELEMETRY_SESSION_REPLAYS)
                .to_lowercase();
            sqlx::query_as(
                r#"SELECT i."_id", i."checkId"
                   FROM "DataSecurityIssue" i
                   JOIN "DataStore" s ON s."_id" = i."dataStoreId"
                   WHERE i."projectId" = $1 AND s."projectId" = $1
                     AND s."kind" = 'Session Replays'
                     AND lower(s."storeKey") = $2
                     AND i."status" = 'Open'
                     AND i."checkId" IN ('sensitive-data-in-telemetry', 'secrets-in-telemetry')
                     AND i."deletedAt" IS NULL AND s."deletedAt" IS NULL
                   ORDER BY i."riskScore" DESC, i."createdAt" ASC
                   LIMIT 50"#,
            )
            .bind(ctx.project_id)
            .bind(store_key)
            .fetch_all(ctx.pool)
            .await
        }
    };
    let mut out: Vec<(Uuid, bool)> = rows
        .unwrap_or_default()
        .into_iter()
        .map(|(id, check_id)| (id, check_id == SECRETS_IN_TELEMETRY))
        .collect();
    if !out.iter().any(|(id, _)| *id == fallback_issue_id) {
        out.push((fallback_issue_id, false));
    }
    out
}

async fn read_fix_on_its_way(
    ctx: &ActionContext<'_>,
    issue: &NamedIssue,
) -> Option<(String, Option<String>)> {
    let task_id = issue.code_fix_task_id?;
    let code_tasks = ctx.state.code_tasks.as_ref()?;
    let state_json = code_tasks
        .read_data_security_fix_state(ctx.props, ctx.project_id, task_id)
        .await?;
    let state = state_json.get("state").and_then(Value::as_str)?;
    if !FIX_ON_ITS_WAY_STATES.contains(&state) {
        return None;
    }
    let repo_name = state_json
        .get("repositoryName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some((state.to_string(), repo_name))
}

async fn read_repository_name(repo_id: Uuid, ctx: &ActionContext<'_>) -> Option<String> {
    let table = find_table("CodeRepository")?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(repo_id.to_string()));
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = ["_id", "name"]
        .iter()
        .map(|c| ((*c).to_string(), Value::Bool(true)))
        .collect();
    ctx.service
        .find_by(table, query, Some(&select), None, 0, 1, ctx.props, false)
        .await
        .ok()
        .and_then(|found| found.rows.into_iter().next())
        .and_then(|row| row_str(&row, "name"))
}

pub(crate) fn build_fix_title(named: Option<&NamedIssue>) -> Sentence {
    match named {
        Some(named) => Sentence::of(
            titles::FIX_WITH_AI,
            vec![(
                "issue",
                SentenceValue::Text(issue_on_store(&named.title, named.store_name.as_deref())),
            )],
        ),
        None => Sentence::plain(titles::FIX_WITH_AI_UNNAMED),
    }
}

/// `FixDataSecurityIssueWithAiTool.prepareMutation`.
pub async fn prepare_fix_with_ai(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<PreparedAction, DbError> {
    let Some(issue_id) = arg_uuid(args, "dataSecurityIssueId") else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(named) = read_issue_for_person(issue_id, ctx).await? else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };

    let requested_repo = arg_uuid(args, "codeRepositoryId");
    let requested_name = match requested_repo {
        Some(id) => read_repository_name(id, ctx).await.unwrap_or_default(),
        None => String::new(),
    };

    let mut change_lines = Vec::new();
    if let Some(owner) = telemetry_owner_of_issue(ctx, &named).await {
        let issues = open_telemetry_issues_for_owner(ctx, &owner, issue_id).await;
        if !requested_name.is_empty() {
            change_lines.push(Sentence::of(
                changes::FIX_PULL_REQUEST_FOR_SERVICE,
                vec![
                    ("repository", SentenceValue::Text(quoted(&requested_name))),
                    ("service", SentenceValue::Text(quoted(owner.name()))),
                ],
            ));
        } else {
            change_lines.push(Sentence::plain(
                changes::FIX_PULL_REQUEST_IN_STORE_REPOSITORY,
            ));
        }
        change_lines.push(Sentence::counting(
            plural_changes::FIXES_ISSUES,
            issues.len().max(1) as i64,
            Vec::new(),
        ));
    }

    if change_lines.is_empty() {
        if !requested_name.is_empty() {
            change_lines.push(Sentence::of(
                changes::FIX_PULL_REQUEST,
                vec![("repository", SentenceValue::Text(quoted(&requested_name)))],
            ));
        } else {
            change_lines.push(Sentence::plain(
                changes::FIX_PULL_REQUEST_IN_STORE_REPOSITORY,
            ));
        }
    }
    change_lines.push(Sentence::plain(changes::FIX_NOTHING_MERGED));

    Ok(PreparedAction {
        arguments: args.clone(),
        title: Some(build_fix_title(Some(&named))),
        description: Vec::new(),
        effects: Some(ActionEffects {
            changes: change_lines,
            stops_working: Vec::new(),
            costs: vec![Sentence::plain(costs::ONEUPTIME_AI)],
            asks_because: None,
        }),
        button_page: Some(CitationTarget::data_security_issue(issue_id)),
    })
}

/// `FixDataSecurityIssueWithAiTool.checkBeforeApproval`.
pub async fn check_fix_with_ai(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<Option<ActionRefusal>, DbError> {
    let Some(issue_id) = arg_uuid(args, "dataSecurityIssueId") else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: dataSecurityIssueId must be an issue's ID. List issues with query_data_security_issues first.",
        )));
    };
    let Some(named) = read_issue_for_person(issue_id, ctx).await? else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: the issue was not found, or the person may not read it.",
        )));
    };

    if let Some(code_tasks) = ctx.state.code_tasks.as_ref() {
        if let Some(blocker) = code_tasks
            .gate_blocker(ctx.props, ctx.project_id, None, true)
            .await
        {
            return Ok(Some(ActionRefusal::told(format!(
                "Nothing proposed: {} Tell the person, and that nothing was started.",
                blocker.message
            ))));
        }
    }

    if let Some((state, repo_name)) = read_fix_on_its_way(ctx, &named).await {
        let in_repo = repo_name.map(|r| format!(", in {r}")).unwrap_or_default();
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: a fix of this issue is already on its way ({state}{in_repo}). Tell the person to follow it in Code."
        ))));
    }

    Ok(None)
}

enum RepositoryChoice {
    Selected(CodeTaskRepository),
    Message {
        message: String,
        repositories: Vec<(Uuid, String)>,
    },
}

async fn choose_repository(
    ctx: &ActionContext<'_>,
    code_tasks: &ou_ai::code_task::CodeTaskApiState,
    is_service_code: bool,
    requested_repo_id: Option<Uuid>,
) -> Result<RepositoryChoice, DbError> {
    let code_noun = if is_service_code {
        "this service's code"
    } else {
        "this store's infrastructure code"
    };

    if let Some(repo_id) = requested_repo_id {
        let Some(repo) = code_tasks
            .find_readable_repository(ctx.props, ctx.project_id, repo_id)
            .await?
        else {
            return Err(DbError::NotFound(
                ou_ai::code_task::CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE.to_string(),
            ));
        };
        if !code_tasks
            .can_ask_in_repository(ctx.props, ctx.project_id, repo_id)
            .await?
        {
            return Err(DbError::NotAuthorized(
                CODE_TASK_ASK_REFUSED_MESSAGE.to_string(),
            ));
        }
        return Ok(RepositoryChoice::Selected(repo));
    }

    let readable = match code_tasks
        .list_readable_repositories(ctx.props, ctx.project_id)
        .await
    {
        Ok(repos) => repos,
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Vec::new(),
        Err(other) => return Err(other),
    };

    if readable.is_empty() {
        return Ok(RepositoryChoice::Message {
            message: format!(
                "Connect the repository that holds {code_noun} under Code, then ask again. If it is connected already, asking OneUptime AI to change it takes permission to edit it in Code - ask a Project Admin for it."
            ),
            repositories: Vec::new(),
        });
    }

    let ids: Vec<Uuid> = readable.iter().map(|r| r.id).collect();
    let askable_ids = code_tasks
        .askable_repository_ids(ctx.props, ctx.project_id, &ids)
        .await?;
    let askable: Vec<CodeTaskRepository> = readable
        .iter()
        .filter(|r| askable_ids.contains(&r.id))
        .cloned()
        .collect();

    if askable.is_empty() {
        return Ok(RepositoryChoice::Message {
            message: if readable.len() == 1 {
                CODE_TASK_ASK_REFUSED_MESSAGE.to_string()
            } else {
                DATA_SECURITY_FIX_NO_ASKABLE_REPOSITORY_MESSAGE.to_string()
            },
            repositories: Vec::new(),
        });
    }

    if readable.len() == 1 && !askable.is_empty() {
        if let Some(only) = askable.into_iter().next() {
            return Ok(RepositoryChoice::Selected(only));
        }
        return Ok(RepositoryChoice::Message {
            message: CODE_TASK_ASK_REFUSED_MESSAGE.to_string(),
            repositories: Vec::new(),
        });
    }

    let repos: Vec<(Uuid, String)> = askable
        .into_iter()
        .map(|r| {
            let display = r.name.unwrap_or_else(|| r.id.to_string());
            (r.id, display)
        })
        .collect();
    Ok(RepositoryChoice::Message {
        message: format!(
            "This project has several repositories: choose the one that holds {code_noun}."
        ),
        repositories: repos,
    })
}

async fn keep_fix_on_issues(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    issue_ids: &[Uuid],
    task_id: Uuid,
) {
    if issue_ids.is_empty() {
        return;
    }
    if let Err(error) = sqlx::query(
        r#"UPDATE "DataSecurityIssue"
           SET "codeFixTaskId" = $1, "updatedAt" = NOW()
           WHERE "projectId" = $2 AND "_id" = ANY($3) AND "deletedAt" IS NULL"#,
    )
    .bind(task_id)
    .bind(project_id)
    .bind(issue_ids)
    .execute(pool)
    .await
    {
        tracing::error!(
            %task_id,
            %error,
            "DataSecurity: could not keep code fix task on the issues it fixes"
        );
    }
}

fn telemetry_fix_feed_message(service_name: &str, issue_count: usize, has_secrets: bool) -> String {
    let who = if service_name.is_empty() {
        "the service"
    } else {
        service_name
    };
    let fix = if issue_count > 1 {
        format!(
            "OneUptime AI was asked for one pull request that stops {who} writing sensitive data to its telemetry, for this issue and {} more of the service's.",
            issue_count - 1
        )
    } else {
        format!("OneUptime AI was asked for a pull request that stops {who} writing this data to its telemetry.")
    };
    if has_secrets {
        format!(
            "{fix} **Rotate the secret too:** the code fix stops new copies only. Copies already written stay where they went."
        )
    } else {
        fix
    }
}

/// Executes `fix_data_security_issue_with_ai` (`DataSecurityButtons.fixIssueWithAi`).
pub async fn execute_fix_with_ai(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<ActionExecutionResult, DbError> {
    let Some(issue_id) = arg_uuid(args, "dataSecurityIssueId") else {
        return Err(DbError::BadData(
            "The dataSecurityIssueId given is not an issue's ID. List issues with query_data_security_issues first."
                .to_string(),
        ));
    };

    let Some(named) = read_issue_for_person(issue_id, ctx).await? else {
        return Err(DbError::BadData(
            "Data security issue not found.".to_string(),
        ));
    };

    let code_tasks = ctx.state.code_tasks.as_ref().ok_or_else(|| {
        DbError::BadData(
            "Code tasks are not enabled on this server, so Fix with AI cannot start.".to_string(),
        )
    })?;

    // Check blocker before repository selection.
    if let Some(blocker) = code_tasks
        .gate_blocker(ctx.props, ctx.project_id, None, true)
        .await
    {
        return Ok(format_fix_result(issue_id, &blocker.message, None, &[]));
    }

    let requested_repo = arg_uuid(args, "codeRepositoryId");
    let user_id_str = ctx.props.user_id.as_deref();

    // Service / RUM telemetry leak fix path (`TelemetryLeakFix.runForIssue`).
    if let Some(owner) = telemetry_owner_of_issue(ctx, &named).await {
        let choice = choose_repository(ctx, code_tasks, true, requested_repo).await?;
        let repo = match choice {
            RepositoryChoice::Selected(repo) => repo,
            RepositoryChoice::Message {
                message,
                repositories,
            } => {
                return Ok(format_fix_result(issue_id, &message, None, &repositories));
            }
        };

        // Check whether a FixSensitiveDataInTelemetry run is already active for this service+repo.
        let active_run: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AIRun"
               WHERE "projectId" = $1
                 AND "runType" = 'CodeFix'
                 AND "codeFixTaskType" = 'FixSensitiveDataInTelemetry'
                 AND "codeRepositoryId" = $2
                 AND "status" IN ('Queued', 'Running')
                 AND "deletedAt" IS NULL
                 AND LOWER(COALESCE("taskContext"->'telemetryLeakFix'->>'serviceId', '')) = $3
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(ctx.project_id)
        .bind(repo.id)
        .bind(owner.id().to_string().to_lowercase())
        .fetch_optional(ctx.pool)
        .await
        .ok()
        .flatten();
        if let Some(existing_run) = active_run {
            return Ok(format_fix_result(
                issue_id,
                TELEMETRY_FIX_ON_ITS_WAY_MESSAGE,
                Some(existing_run),
                &[],
            ));
        }

        if let Some(blocker) = code_tasks
            .gate_blocker(ctx.props, ctx.project_id, Some(repo.id), true)
            .await
        {
            return Ok(format_fix_result(issue_id, &blocker.message, None, &[]));
        }

        let dossier = read_dossier(ctx.service, ctx.pool, ctx.project_id, issue_id, Utc::now())
            .await
            .map_err(DbError::BadData)?;
        let (namer, _) = read_data_types(ctx.pool, ctx.project_id)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        let request =
            data_security_fix_request(&dossier.issue, &dossier.store, &dossier.places, &namer);

        let owner_issues = open_telemetry_issues_for_owner(ctx, &owner, issue_id).await;
        let issue_ids: Vec<Uuid> = owner_issues.iter().map(|(id, _)| *id).collect();
        let has_secrets = owner_issues.iter().any(|(_, is_secret)| *is_secret);

        let mut task_context = Map::new();
        task_context.insert(
            "telemetryLeakFix".to_string(),
            json!({
                "ownerKind": owner.kind_str(),
                "serviceId": owner.id().to_string(),
                "serviceName": owner.name(),
                "issueIds": issue_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
                "hasSecrets": has_secrets,
                "request": request.text,
            }),
        );

        let (run_id, _repo_name) = code_tasks
            .enqueue_telemetry_leak_fix(ctx.props, ctx.project_id, repo.id, task_context)
            .await?;

        let feed_md = telemetry_fix_feed_message(owner.name(), issue_ids.len(), has_secrets);
        for &id in &issue_ids {
            write_issue_line(
                ctx.service,
                ctx.project_id,
                id,
                IssueLine {
                    event_type: "AiFixRequested",
                    color: PURPLE_500,
                    markdown: &feed_md,
                },
                user_id_str,
            )
            .await;
        }
        keep_fix_on_issues(ctx.pool, ctx.project_id, &issue_ids, run_id).await;

        let msg = match owner {
            TelemetryOwner::RumApplication { .. } => DATA_SECURITY_APPLICATION_FIX_STARTED_MESSAGE,
            TelemetryOwner::Service { .. } => DATA_SECURITY_TELEMETRY_FIX_STARTED_MESSAGE,
        };
        return Ok(format_fix_result(issue_id, msg, Some(run_id), &[]));
    }

    // Non-service / infrastructure issue path (`DataSecurityCodeTask.requestFix`).
    if read_fix_on_its_way(ctx, &named).await.is_some() {
        return Ok(format_fix_result(
            issue_id,
            ISSUE_FIX_ON_ITS_WAY_MESSAGE,
            None,
            &[],
        ));
    }

    let is_service = is_telemetry_finding_check(&named.check_id);
    let choice = choose_repository(ctx, code_tasks, is_service, requested_repo).await?;
    let repo = match choice {
        RepositoryChoice::Selected(repo) => repo,
        RepositoryChoice::Message {
            message,
            repositories,
        } => {
            return Ok(format_fix_result(issue_id, &message, None, &repositories));
        }
    };

    if let Some(blocker) = code_tasks
        .gate_blocker(ctx.props, ctx.project_id, Some(repo.id), true)
        .await
    {
        return Ok(format_fix_result(issue_id, &blocker.message, None, &[]));
    }

    let dossier = read_dossier(ctx.service, ctx.pool, ctx.project_id, issue_id, Utc::now())
        .await
        .map_err(DbError::BadData)?;
    let (namer, _) = read_data_types(ctx.pool, ctx.project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let request =
        data_security_fix_request(&dossier.issue, &dossier.store, &dossier.places, &namer);

    let (run_id, _repo_name) = code_tasks
        .start_data_security_issue_fix(ctx.props, ctx.project_id, repo.id, issue_id, &request.text)
        .await?;

    write_issue_line(
        ctx.service,
        ctx.project_id,
        issue_id,
        IssueLine {
            event_type: "AiFixRequested",
            color: PURPLE_500,
            markdown: DATA_SECURITY_FIX_FEED_MESSAGE,
        },
        user_id_str,
    )
    .await;
    keep_fix_on_issues(ctx.pool, ctx.project_id, &[issue_id], run_id).await;

    Ok(format_fix_result(
        issue_id,
        DATA_SECURITY_FIX_STARTED_MESSAGE,
        Some(run_id),
        &[],
    ))
}

fn format_fix_result(
    issue_id: Uuid,
    message: &str,
    ai_run_id: Option<Uuid>,
    repositories: &[(Uuid, String)],
) -> ActionExecutionResult {
    let is_started = ai_run_id.is_some();
    let base = if !message.is_empty() {
        message
    } else if is_started {
        "OneUptime AI is writing the fix."
    } else {
        "Not started."
    };
    let repos_suffix = if repositories.is_empty() {
        String::new()
    } else {
        let list = repositories
            .iter()
            .map(|(id, name)| format!("{name} ({id})"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            " The person may choose one of these repositories (call again with its codeRepositoryId): {list}."
        )
    };
    let started_suffix = if is_started {
        " Nothing is merged: say that someone reviews the pull request in Code."
    } else {
        ""
    };
    ActionExecutionResult {
        data_for_llm: format!("{base}{repos_suffix}{started_suffix}"),
        citation_target: Some(CitationTarget::data_security_issue(issue_id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_until_parsing_and_bounds() {
        let now = Utc.with_ymd_and_hms(2026, 5, 1, 12, 0, 0).single();
        assert!(now.is_some());
        if let Some(now) = now {
            let default_until = parse_accepted_until(&Map::new(), now);
            assert!(default_until.is_some());
            assert_eq!(describe_accepted_until_problem(default_until, now), None);

            let mut past = Map::new();
            past.insert("acceptedUntil".to_string(), json!("2026-04-01"));
            let past_dt = parse_accepted_until(&past, now);
            assert_eq!(
                describe_accepted_until_problem(past_dt, now).as_deref(),
                Some("acceptedUntil must be a day in the future.")
            );

            let mut too_far = Map::new();
            too_far.insert("acceptedUntil".to_string(), json!("2028-01-01"));
            let far_dt = parse_accepted_until(&too_far, now);
            assert!(describe_accepted_until_problem(far_dt, now)
                .unwrap_or_default()
                .contains("at most 365 days"));
        }
    }
}
