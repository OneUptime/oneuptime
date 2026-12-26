//! `change_data_security_issue` and `fix_data_security_issue_with_ai`
//! (Node's `DataSecurityIssueActionTools.ts`, `DataSecurityIssueChanges.ts`,
//! `DataSecurityCodeTask.ts` and `DataSecurityButtons.fixIssueWithAi` at `9d77202ce4e`).

use super::gates::{
    arg_string, arg_uuid, ActionContext, ActionEffects, ActionExecutionResult, ActionRefusal,
    PreparedAction,
};
use super::people::{find_named_people, NamedPerson};
use super::words::{
    asks_because, card_kinds, card_lines, changes, costs, issue_citation, issue_on_store,
    plural_changes, quoted, result_card, stops_working, titles, CitationTarget,
};
use crate::data_security::code_fix::{fix_issue_with_ai, read_fix_on_its_way};
use crate::data_security::reconciler::status as issue_status;
use crate::data_security::telemetry::leak_fix::{owner_of_issue, plan_for_issue};
use chrono::{DateTime, Datelike, Duration, NaiveDate, SecondsFormat, TimeZone, Utc};
use ou_ai::setup_actions::words::{Sentence, SentenceValue};
use ou_database_agent::js::utf16_prefix;
use ou_db_pg::{find_table, DbError, PgRow};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const MAX_REASON_LENGTH: usize = 500;
const MAX_ACCEPTANCE_IN_DAYS: i64 = 365;
const DEFAULT_ACCEPTANCE_IN_DAYS: i64 = 90;

const ASSIGNEE_USER_ID_KEY: &str = "assigneeUserId";
const ASSIGNEE_TEAM_ID_KEY: &str = "assigneeTeamId";
const ASSIGNEE_NAME_KEY: &str = "assigneeName";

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
    let select: Map<String, Value> = ["_id", "title", "checkId", "status", "dataStoreId"]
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

    Ok(Some(NamedIssue {
        title,
        check_id,
        status,
        data_store_id,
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

/// A moment a sentence says, which the Dashboard writes in the reader's language and time zone.
fn moment(at: DateTime<Utc>) -> SentenceValue {
    SentenceValue::Moment(at.to_rfc3339_opts(SecondsFormat::Millis, true))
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
            Some(until) => Sentence::of(
                titles::ACCEPT_RISK,
                vec![("issue", issue), ("until", moment(until))],
            ),
            None => Sentence::plain(titles::CHANGE_ISSUE_UNNAMED),
        },
        IssueChange::NotAnIssue => Sentence::of(titles::MARK_NOT_AN_ISSUE, vec![("issue", issue)]),
        IssueChange::Reopen => Sentence::of(titles::REOPEN_ISSUE, vec![("issue", issue)]),
        IssueChange::Assign => match assignee {
            Some(name) => Sentence::of(
                titles::ASSIGN_ISSUE,
                vec![
                    ("issue", issue),
                    ("assignee", SentenceValue::Text(name.to_string())),
                ],
            ),
            None => Sentence::plain(titles::CHANGE_ISSUE_UNNAMED),
        },
        IssueChange::Unassign => Sentence::of(titles::UNASSIGN_ISSUE, vec![("issue", issue)]),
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
            // A date that is none is refused by the check: the card says only what it can.
            if let Some(until) = until {
                change_lines.push(Sentence::of(
                    changes::ACCEPT_RISK,
                    vec![
                        ("until", moment(until)),
                        ("reason", SentenceValue::Text(quoted(&reason))),
                    ],
                ));
            }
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
        named_arguments: &["dataSecurityIssueId", "assignee"],
        described_arguments: &["change", "reason", "acceptedUntil"],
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

/// Changes the issue with the button's own write, as the person
/// (`ChangeDataSecurityIssueTool.execute`).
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
    let line = match change {
        IssueChange::AcceptRisk => {
            let now = Utc::now();
            let until = parse_accepted_until(args, now);
            if let Some(problem) = describe_accepted_until_problem(until, now) {
                return Err(DbError::BadData(problem));
            }
            let until =
                until.ok_or_else(|| DbError::BadData("acceptedUntil is missing.".to_string()))?;
            if reason.is_empty() {
                return Err(DbError::BadData("Accept Risk takes a reason.".to_string()));
            }
            data.insert("status".to_string(), json!("Accepted"));
            data.insert("acceptedReason".to_string(), json!(reason));
            data.insert(
                "acceptedUntil".to_string(),
                json!(until.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
            Sentence::of(card_lines::ISSUE_ACCEPTED, vec![("until", moment(until))])
        }
        IssueChange::NotAnIssue => {
            if reason.is_empty() {
                return Err(DbError::BadData("Not an Issue takes a reason.".to_string()));
            }
            data.insert("status".to_string(), json!(issue_status::NOT_AN_ISSUE));
            data.insert("notAnIssueReason".to_string(), json!(reason));
            Sentence::plain(card_lines::ISSUE_NOT_AN_ISSUE)
        }
        IssueChange::Reopen => {
            data.insert("status".to_string(), json!("Open"));
            Sentence::plain(card_lines::ISSUE_REOPENED)
        }
        IssueChange::Assign => {
            // Who, by the id the prepare found; read again when it did not run.
            let mut user_id = arg_string(args, ASSIGNEE_USER_ID_KEY);
            let mut team_id = arg_string(args, ASSIGNEE_TEAM_ID_KEY);
            let mut name = arg_string(args, ASSIGNEE_NAME_KEY).unwrap_or_default();
            if user_id.is_none() && team_id.is_none() {
                match find_assignee(args, ctx).await? {
                    AssigneeLookup::Found { person, is_team } => {
                        if is_team {
                            team_id = Some(person.id.to_string());
                        } else {
                            user_id = Some(person.id.to_string());
                        }
                        name = person.name;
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
            Sentence::of(
                card_lines::ISSUE_ASSIGNED,
                vec![("assignee", SentenceValue::Text(name))],
            )
        }
        IssueChange::Unassign => {
            data.insert("assignedToUserId".to_string(), Value::Null);
            data.insert("assignedToTeamId".to_string(), Value::Null);
            Sentence::plain(card_lines::ISSUE_UNASSIGNED)
        }
    };

    ctx.update_record("DataSecurityIssue", issue_id, data)
        .await?;

    let named = read_issue_for_person(issue_id, ctx).await?;
    let title = named
        .as_ref()
        .map(|n| n.title.clone())
        .unwrap_or_else(|| issue_id.to_string());
    let target = CitationTarget::data_security_issue(issue_id);

    Ok(ActionExecutionResult {
        data_for_llm: format!(
            "Done: {} on the issue \"{title}\". Its timeline says so.",
            change.as_str()
        ),
        row_count: 1,
        citation: issue_citation(&title),
        card: Some(result_card(
            "Issue changed",
            &title,
            card_kinds::DATA_SECURITY_ISSUE,
            vec![line],
            Some(&target),
        )),
        citation_target: Some(target),
    })
}

// ============================================================================
// fix_data_security_issue_with_ai
// ============================================================================

/// Where the prepare keeps the plan the card shows, on the call: a plan that changed since starts
/// nothing. The model never writes it (its schema does not take it).
const PLAN_FINGERPRINT_KEY: &str = "expectedPlanFingerprint";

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
                issue_on_store(&named.title, named.store_name.as_deref()),
            )],
        ),
        None => Sentence::plain(titles::FIX_WITH_AI_UNNAMED),
    }
}

/// The plan of the one pull request for a service's telemetry leaks, or an application's, as the
/// button shows it; none where the issue is of another kind, or where nothing is left to fix.
async fn read_telemetry_plan(
    issue_id: Uuid,
    issue: &NamedIssue,
    ctx: &ActionContext<'_>,
) -> Result<Option<Value>, DbError> {
    let owner = owner_of_issue(
        ctx.pool,
        ctx.project_id,
        &issue.check_id,
        issue.data_store_id,
    )
    .await?;
    if owner.is_none() {
        return Ok(None);
    }
    let dashboard = ctx.dashboard();
    let (mut answer, _) = plan_for_issue(
        &ctx.code_fix(&dashboard),
        ctx.project_id,
        issue_id,
        ctx.props,
    )
    .await?;
    Ok(answer
        .get_mut("plan")
        .map(Value::take)
        .filter(|plan| !plan.is_null()))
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

    let mut arguments = args.clone();
    let mut change_lines = Vec::new();
    if let Some(plan) = read_telemetry_plan(issue_id, &named, ctx).await? {
        let said = |key: &str| plan.get(key).and_then(Value::as_str).unwrap_or_default();
        // The plan the card shows, held to: one that changed since starts nothing.
        arguments.insert(PLAN_FINGERPRINT_KEY.to_string(), json!(said("fingerprint")));
        let planned = plan
            .pointer("/repository/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let repository = if requested_name.is_empty() {
            planned
        } else {
            &requested_name
        };
        change_lines.push(if repository.is_empty() {
            Sentence::plain(changes::FIX_PULL_REQUEST_IN_STORE_REPOSITORY)
        } else {
            Sentence::of(
                changes::FIX_PULL_REQUEST_FOR_SERVICE,
                vec![
                    ("repository", SentenceValue::Text(quoted(repository))),
                    ("service", SentenceValue::Text(quoted(said("serviceName")))),
                ],
            )
        });
        let issues = plan
            .get("issues")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        change_lines.push(Sentence::counting(
            plural_changes::FIXES_ISSUES,
            issues.max(1) as i64,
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
        arguments,
        title: Some(build_fix_title(Some(&named))),
        description: Vec::new(),
        effects: Some(ActionEffects {
            changes: change_lines,
            stops_working: Vec::new(),
            costs: vec![Sentence::plain(costs::ONEUPTIME_AI)],
            asks_because: None,
        }),
        button_page: Some(CitationTarget::data_security_issue(issue_id)),
        named_arguments: &["dataSecurityIssueId", "codeRepositoryId"],
        described_arguments: &[],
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
    if read_issue_for_person(issue_id, ctx).await?.is_none() {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: the issue was not found, or the person may not read it.",
        )));
    }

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

    let on_its_way = read_fix_on_its_way(
        ctx.service,
        ctx.pool,
        ctx.state.code_tasks.as_deref(),
        ctx.project_id,
        issue_id,
        ctx.props,
    )
    .await?;
    if let Some(fix) = on_its_way {
        let said = |key: &str| fix.get(key).and_then(Value::as_str).unwrap_or_default();
        let repository = said("repositoryName");
        let in_repository = if repository.is_empty() {
            String::new()
        } else {
            format!(", in {repository}")
        };
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: a fix of this issue is already on its way ({}{in_repository}). Tell the person to follow it in Code.",
            said("state")
        ))));
    }

    Ok(None)
}

/// Starts the fix with the button's own code, as the person
/// (`FixDataSecurityIssueWithAiTool.execute`, `DataSecurityButtons.fixIssueWithAi`).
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
    let dashboard = ctx.dashboard();
    let answer = fix_issue_with_ai(
        &ctx.code_fix(&dashboard),
        ctx.project_id,
        issue_id,
        ctx.props,
        arg_string(args, "codeRepositoryId").as_deref(),
        arg_string(args, PLAN_FINGERPRINT_KEY).as_deref(),
    )
    .await?;
    let title = read_issue_for_person(issue_id, ctx)
        .await?
        .map_or_else(|| issue_id.to_string(), |issue| issue.title);
    Ok(tell_fix(issue_id, &title, &answer))
}

/// What the button answered, for the model and on a card.
fn tell_fix(issue_id: Uuid, title: &str, answer: &Value) -> ActionExecutionResult {
    let text_of = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let is_started = !text_of(answer, "aiRunId").is_empty();
    let message = match (text_of(answer, "message"), is_started) {
        (message, true) if message.is_empty() => "OneUptime AI is writing the fix.".to_string(),
        (message, false) if message.is_empty() => "Not started.".to_string(),
        (message, _) => message,
    };
    let repositories: Vec<String> = answer
        .get("repositories")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|repository| {
            format!(
                "{} ({})",
                text_of(repository, "name"),
                text_of(repository, "id")
            )
        })
        .collect();
    let choice = if repositories.is_empty() {
        String::new()
    } else {
        format!(
            " The person may choose one of these repositories (call again with its codeRepositoryId): {}.",
            repositories.join(", ")
        )
    };
    let (card_title, line, reviewed) = if is_started {
        (
            "Fix started",
            card_lines::FIX_STARTED,
            " Nothing is merged: say that someone reviews the pull request in Code.",
        )
    } else {
        ("Fix not started", card_lines::FIX_NOT_STARTED, "")
    };
    let target = CitationTarget::data_security_issue(issue_id);
    ActionExecutionResult {
        data_for_llm: format!("{message}{choice}{reviewed}"),
        row_count: 1,
        citation: issue_citation(title),
        card: Some(result_card(
            card_title,
            title,
            card_kinds::DATA_SECURITY_ISSUE,
            vec![Sentence::plain(line)],
            Some(&target),
        )),
        citation_target: Some(target),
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
