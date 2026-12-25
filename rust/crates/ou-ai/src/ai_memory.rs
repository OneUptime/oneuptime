//! What OneUptime AI remembers of past incidents and alerts (Node's `AIMemory` and
//! `MemoryReader`, #7672): the analyses people confirmed, the fixes that were verified, and the
//! code-fix pull requests whose production outcome is known.
//!
//! Every read is made for its reader ([`MemoryReader`]), through the model service: everyone who
//! may read what a run of OneUptime AI's writes (`ReadAudience`, #9576) - never a private record,
//! nor one an owner or a label sets apart from one of them - or one person, with their own
//! permissions. An incident, an alert, a fix or a run the reader may not read is never named or
//! counted, and a kind a person's role may not read at all is a read of nothing
//! (`MemoryReads.orNothing`), the rest still read. Nothing here fails the caller: what cannot be
//! read is logged and left out.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, FindBy, InteractionProps, PgRow, PgService, ReadAudience};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::auto_remediation::command_plan::{CommandPlan, CommandRunStatus};
use crate::governance::untrusted_line;
use crate::prompt_text;

/// The most verified fixes read for a set of records (`MAX_FIXES_READ`).
const MAX_FIXES_READ: u32 = 20;
/// The most commands a fix is told by (`MAX_FIX_COMMANDS`), and the longest each is.
const MAX_FIX_COMMANDS: usize = 3;
const MAX_FIX_COMMAND_CHARS: usize = 200;
/// The longest a runbook's name is.
const MAX_RUNBOOK_NAME_CHARS: usize = 120;
/// The most merged code-fix pull requests read (`MAX_CODE_FIX_PRS_READ`).
const MAX_CODE_FIX_PRS_READ: u32 = 50;
/// The most code-fix outcomes a record is remembered with (`MAX_CODE_FIX_OUTCOMES_PER_RECORD`).
pub const MAX_CODE_FIX_OUTCOMES_PER_RECORD: usize = 2;
/// The longest a code fix's title, repository and production summary are.
const MAX_CODE_FIX_TITLE_CHARS: usize = 120;
const MAX_CODE_FIX_REPO_CHARS: usize = 80;
const MAX_CODE_FIX_SUMMARY_CHARS: usize = 180;
/// The most confirmed analyses read (`MAX_ANALYSES_READ`).
const MAX_ANALYSES_READ: u32 = 200;

/// The kinds of record OneUptime AI investigates and remembers (`MemorySubjectKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemorySubjectKind {
    /// An incident.
    Incident,
    /// An alert.
    Alert,
}

impl MemorySubjectKind {
    /// Its name on the page.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    /// The column of a run that names it.
    fn run_column(self) -> &'static str {
        match self {
            Self::Incident => "triggeredByIncidentId",
            Self::Alert => "triggeredByAlertId",
        }
    }

    /// The column of a fix that names it.
    fn fix_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
        }
    }
}

/// How OneUptime AI fixed a record, verified (`VerifiedFix`): the line a prompt reads, and the
/// runbook it started or the commands of its plan that ran, as a page draws them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedFix {
    /// The line.
    pub text: String,
    /// The runbook it started.
    pub runbook_name: Option<String>,
    /// The commands that ran.
    pub commands: Vec<String>,
}

/// A production outcome a code fix can be remembered with (`CodeFixOutcomeStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeFixOutcomeStatus {
    /// It fixed the problem in production.
    Verified,
    /// It made things worse in production.
    Regressed,
}

impl CodeFixOutcomeStatus {
    /// Its name, as stored and as the page reads it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "Verified",
            Self::Regressed => "Regressed",
        }
    }
}

/// A merged code-fix pull request whose production check settled (`CodeFixOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeFixOutcome {
    /// Its id, lower case; or its repository and number when it has none.
    pub pull_request_id: String,
    /// Its number, when it has one.
    pub pull_request_number: Option<i64>,
    /// Its title, on one line.
    pub title: String,
    /// `organization/repository`, when known.
    pub repository: Option<String>,
    /// How it fared.
    pub status: CodeFixOutcomeStatus,
    /// What the production check said.
    pub production_summary: Option<String>,
    /// When it was decided.
    pub decided_at: DateTime<Utc>,
    /// The line a prompt reads.
    pub text: String,
}

/// Whose reads OneUptime AI's memory makes (Node's `MemoryReader`, #7672).
#[derive(Debug, Clone, Copy)]
pub enum MemoryReader<'a> {
    /// Everyone who may see what a run of OneUptime AI's writes: what every one of them may read
    /// (`ReadAudience`, #9576) - never a private record, nor one an owner or a label sets apart
    /// from one of them.
    Audience(&'a ReadAudience),
    /// A person's own, as a request of theirs carries them: what they may read.
    Person(&'a InteractionProps),
}

impl MemoryReader<'_> {
    /// A read of `table` for the reader (`MemoryReads.propsOf`): for an audience, as OneUptime in
    /// its project, narrowed by it; for a person, with their own permissions.
    pub fn find_by(&self, table: &PgTableDescriptor, query: Map<String, Value>) -> FindBy {
        match self {
            Self::Audience(audience) => audience.find_by(table, query),
            Self::Person(props) => FindBy::new(query, (*props).clone()),
        }
    }

    /// The audience, when the reader is one.
    pub fn audience(&self) -> Option<&ReadAudience> {
        match self {
            Self::Audience(audience) => Some(audience),
            Self::Person(_) => None,
        }
    }
}

/// A read the reader may not make - a role that may not read the kind, or a plan that does not
/// include it - is a read of nothing (`MemoryReads.orNothing`). `sort` orders by one column,
/// newest (or last) first.
pub(crate) async fn read_or_nothing(
    db: &PgService,
    table: &str,
    query: Map<String, Value>,
    select: Map<String, Value>,
    sort: Option<(&str, &str)>,
    limit: u32,
    reader: MemoryReader<'_>,
) -> Result<Vec<PgRow>, DbError> {
    let table = ou_db_pg::metadata::find_table(table)
        .ok_or_else(|| DbError::Database(format!("No table is named {table}.")))?;
    let mut find = reader.find_by(table, query);
    find.select = Some(select);
    find.sort = sort.map(|(column, order)| {
        let mut sort = Map::new();
        sort.insert(column.to_string(), json!(order));
        sort
    });
    find.limit = limit;
    match db.find_with(table, find).await {
        Ok(found) => Ok(found.rows),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// A select of `columns`.
pub(crate) fn select_of(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

/// A query on `_id`-like `column` naming every id of `ids`.
pub(crate) fn any_of(ids: &[Uuid]) -> Value {
    json!({
        "_type": "Includes",
        "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
    })
}

/// The id `row` holds in `key`.
pub(crate) fn id_at(row: &PgRow, key: &str) -> Option<Uuid> {
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
}

/// The text `row` holds in `key`.
pub(crate) fn text_at<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// When `row` says in `key`.
pub(crate) fn time_at(row: &PgRow, key: &str) -> Option<DateTime<Utc>> {
    text_at(row, key)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// The ids a row lists in `key`, lower case (`carriedIncidentIds`, `carriedAlertIds`).
fn listed(row: &PgRow, key: &str) -> Vec<String> {
    row.get(key)
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .map(|id| {
                    id.as_str()
                        .map(|id| id.trim().to_lowercase())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// OneUptime AI's analysis of each of `ids`, where a person confirmed it
/// (`AIMemory.readConfirmedAnalyses`): the TL;DR of its newest investigation whose human verdict
/// is Confirmed.
pub async fn read_confirmed_analyses(
    db: &PgService,
    reader: MemoryReader<'_>,
    project_id: Uuid,
    kind: MemorySubjectKind,
    ids: &[Uuid],
) -> HashMap<Uuid, String> {
    let mut analyses = HashMap::new();
    if ids.is_empty() {
        return analyses;
    }
    let column = kind.run_column();
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(column.to_string(), any_of(ids));
    query.insert("runType".to_string(), json!("Investigation"));
    query.insert("humanVerdict".to_string(), json!("Confirmed"));
    query.insert("analysisTldr".to_string(), json!({ "_type": "NotNull" }));
    let runs = read_or_nothing(
        db,
        "AIRun",
        query,
        select_of(&[
            "_id",
            "triggeredByIncidentId",
            "triggeredByAlertId",
            "analysisTldr",
            "createdAt",
        ]),
        Some(("createdAt", "DESC")),
        MAX_ANALYSES_READ,
        reader,
    )
    .await;
    let runs = match runs {
        Ok(runs) => runs,
        Err(error) => {
            tracing::error!(%project_id, "AI: failed to load confirmed analyses: {error}");
            return analyses;
        }
    };
    for run in &runs {
        let (Some(key), Some(tldr)) = (id_at(run, column), text_at(run, "analysisTldr")) else {
            continue;
        };
        let tldr = tldr.trim();
        // The newest confirmed analysis of each speaks for it.
        if !tldr.is_empty() {
            analyses.entry(key).or_insert_with(|| tldr.to_string());
        }
    }
    analyses
}

/// How OneUptime AI fixed each of `ids`, when its fix was verified
/// (`AIMemory.readVerifiedFixDetails`): the newest verified fix of each.
pub async fn read_verified_fix_details(
    db: &PgService,
    reader: MemoryReader<'_>,
    project_id: Uuid,
    kind: MemorySubjectKind,
    ids: &[Uuid],
) -> HashMap<Uuid, VerifiedFix> {
    let mut fixes = HashMap::new();
    if ids.is_empty() {
        return fixes;
    }
    let column = kind.fix_column();
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(column.to_string(), any_of(ids));
    query.insert("verificationStatus".to_string(), json!("Verified"));
    let suggestions = read_or_nothing(
        db,
        "AutoRemediationSuggestion",
        query,
        select_of(&[
            "_id",
            "incidentId",
            "alertId",
            "suggestionType",
            "runbookNameSnapshot",
            "commandPlan",
            "createdAt",
        ]),
        Some(("createdAt", "DESC")),
        MAX_FIXES_READ,
        reader,
    )
    .await;
    let suggestions = match suggestions {
        Ok(suggestions) => suggestions,
        Err(error) => {
            tracing::error!(%project_id, "AI: failed to load past incidents' fixes: {error}");
            return fixes;
        }
    };
    for suggestion in &suggestions {
        let Some(key) = id_at(suggestion, column) else {
            continue;
        };
        // The newest verified fix of each record speaks for it.
        if fixes.contains_key(&key) {
            continue;
        }
        if let Some(described) = describe_fix_details(
            text_at(suggestion, "suggestionType"),
            text_at(suggestion, "runbookNameSnapshot"),
            suggestion.get("commandPlan"),
        ) {
            fixes.insert(key, described);
        }
    }
    fixes
}

/// One fix: the commands of its plan that ran, or its runbook - in a line, and apart
/// (`AIMemory.describeFixDetails`). `None` when it ran neither.
pub fn describe_fix_details(
    suggestion_type: Option<&str>,
    runbook_name_snapshot: Option<&str>,
    command_plan: Option<&Value>,
) -> Option<VerifiedFix> {
    match suggestion_type {
        Some("CommandPlan") => {
            let plan = CommandPlan::parse(command_plan)?;
            let commands: Vec<String> = plan
                .commands
                .iter()
                .filter(|command| {
                    command
                        .execution
                        .as_ref()
                        .is_some_and(|run| run.status == CommandRunStatus::Succeeded)
                })
                .take(MAX_FIX_COMMANDS)
                .map(|command| {
                    prompt_text::field(Some(command.command.as_str()), MAX_FIX_COMMAND_CHARS, None)
                })
                .collect();
            if commands.is_empty() {
                return None;
            }
            let ran = commands
                .iter()
                .map(|command| format!("`{}`", command.replace('`', "'")))
                .collect::<Vec<_>>()
                .join("; ");
            Some(VerifiedFix {
                text: format!("ran {ran}"),
                runbook_name: None,
                commands,
            })
        }
        Some("Runbook") => {
            let snapshot = runbook_name_snapshot.filter(|name| !name.is_empty())?;
            let runbook_name = prompt_text::field(Some(snapshot), MAX_RUNBOOK_NAME_CHARS, None);
            Some(VerifiedFix {
                text: format!("ran the runbook \"{runbook_name}\""),
                runbook_name: Some(runbook_name),
                commands: Vec::new(),
            })
        }
        _ => None,
    }
}

/// Whether a pull request or a run carries a record the reading may not name
/// (`hasDisallowedCarriedRecords`): any of the other kind, or one of its kind outside `allowed`.
fn has_disallowed_carried_records(
    row: &PgRow,
    kind: MemorySubjectKind,
    allowed: &HashSet<String>,
) -> bool {
    let (same, other) = match kind {
        MemorySubjectKind::Incident => ("carriedIncidentIds", "carriedAlertIds"),
        MemorySubjectKind::Alert => ("carriedAlertIds", "carriedIncidentIds"),
    };
    if !listed(row, other).is_empty() {
        return true;
    }
    listed(row, same)
        .iter()
        .any(|id| id.is_empty() || !allowed.contains(id))
}

/// One merged code-fix pull request whose production check settled as Verified or Regressed
/// (`AIMemory.describeCodeFixOutcome`); `None` for any other.
pub fn describe_code_fix_outcome(pull_request: &PgRow) -> Option<CodeFixOutcome> {
    if text_at(pull_request, "pullRequestState") != Some("merged") {
        return None;
    }
    let status = match text_at(pull_request, "productionStatus") {
        Some("Verified") => CodeFixOutcomeStatus::Verified,
        Some("Regressed") => CodeFixOutcomeStatus::Regressed,
        _ => return None,
    };
    let pull_request_number = pull_request
        .get("pullRequestNumber")
        .and_then(Value::as_f64)
        .filter(|number| *number > 0.0 && number.fract() == 0.0)
        .map(|number| number as i64);
    let title = untrusted_line(
        text_at(pull_request, "title").unwrap_or(""),
        MAX_CODE_FIX_TITLE_CHARS,
    );
    let organization =
        text_at(pull_request, "repoOrganizationName").filter(|name| !name.is_empty());
    let name = text_at(pull_request, "repoName").filter(|name| !name.is_empty());
    let raw_repository = match (organization, name) {
        (Some(organization), Some(name)) => format!("{organization}/{name}"),
        (_, name) => name.unwrap_or("").to_string(),
    };
    let repository = (!raw_repository.is_empty())
        .then(|| untrusted_line(&raw_repository, MAX_CODE_FIX_REPO_CHARS))
        .filter(|repository| !repository.is_empty());
    let production_summary = text_at(pull_request, "productionSummary")
        .filter(|summary| !summary.trim().is_empty())
        .map(|summary| untrusted_line(summary, MAX_CODE_FIX_SUMMARY_CHARS))
        .filter(|summary| !summary.is_empty());
    let reference = pull_request_number.map_or_else(
        || "Merged code-fix PR".to_string(),
        |number| format!("PR #{number}"),
    );
    let verdict = match status {
        CodeFixOutcomeStatus::Verified => "fixed this in production",
        CodeFixOutcomeStatus::Regressed => "regressed in production",
    };
    let mut text = format!("{reference} {verdict}");
    let quoted_title = serde_json::to_string(&title).unwrap_or_default();
    match (&repository, title.is_empty()) {
        (Some(repository), false) => text.push_str(&format!(" ({quoted_title} in {repository})")),
        (None, false) => text.push_str(&format!(" ({quoted_title})")),
        (Some(repository), true) => text.push_str(&format!(" (in {repository})")),
        (None, true) => {}
    }
    if let Some(summary) = &production_summary {
        text.push_str(&format!(" — {summary}"));
    }
    let decided_at = time_at(pull_request, "productionStatusAt")
        .or_else(|| time_at(pull_request, "mergedAt"))
        .or_else(|| time_at(pull_request, "createdAt"))
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
    let pull_request_id = id_at(pull_request, "_id").map_or_else(
        || {
            format!(
                "{}:{}",
                repository.as_deref().unwrap_or(""),
                pull_request_number.map_or_else(|| title.clone(), |number| number.to_string())
            )
        },
        |id| id.to_string(),
    );
    Some(CodeFixOutcome {
        pull_request_id,
        pull_request_number,
        title,
        repository,
        status,
        production_summary,
        decided_at,
        text,
    })
}

/// The order outcomes are kept in: the newest decided first, then the higher number, then by id.
fn newest_first(a: &CodeFixOutcome, b: &CodeFixOutcome) -> std::cmp::Ordering {
    b.decided_at
        .cmp(&a.decided_at)
        .then_with(|| {
            b.pull_request_number
                .unwrap_or(0)
                .cmp(&a.pull_request_number.unwrap_or(0))
        })
        .then_with(|| a.pull_request_id.cmp(&b.pull_request_id))
}

/// Up to `limit` outcomes, each pull request once, newest first (`selectCodeFixOutcomes`):
/// with both a verified and a regressed one, the newest of each is kept, so a regression is not
/// hidden by a later pull request, nor the other way round.
pub fn select_code_fix_outcomes(outcomes: &[CodeFixOutcome], limit: usize) -> Vec<CodeFixOutcome> {
    if outcomes.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut sorted = outcomes.to_vec();
    sorted.sort_by(newest_first);
    let mut deduped: Vec<CodeFixOutcome> = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_numbers = HashSet::new();
    for outcome in sorted {
        if seen_ids.contains(&outcome.pull_request_id) {
            continue;
        }
        let number_key = outcome.pull_request_number.map(|number| {
            format!(
                "{}#{number}",
                outcome.repository.as_deref().unwrap_or("").to_lowercase()
            )
        });
        if number_key
            .as_ref()
            .is_some_and(|key| seen_numbers.contains(key))
        {
            continue;
        }
        seen_ids.insert(outcome.pull_request_id.clone());
        if let Some(key) = number_key {
            seen_numbers.insert(key);
        }
        deduped.push(outcome);
    }
    if deduped.len() <= limit {
        return deduped;
    }
    if limit >= 2 {
        let newest = |status| deduped.iter().position(|item| item.status == status);
        if let (Some(verified), Some(regressed)) = (
            newest(CodeFixOutcomeStatus::Verified),
            newest(CodeFixOutcomeStatus::Regressed),
        ) {
            let mut picked = vec![verified, regressed];
            for index in 0..deduped.len() {
                if picked.len() >= limit {
                    break;
                }
                if !picked.contains(&index) {
                    picked.push(index);
                }
            }
            let mut kept: Vec<CodeFixOutcome> = picked
                .into_iter()
                .map(|index| deduped[index].clone())
                .collect();
            kept.sort_by(newest_first);
            return kept;
        }
    }
    deduped.truncate(limit);
    deduped
}

/// The merged code-fix pull requests of each of `ids` whose production check settled
/// (`AIMemory.readCodeFixOutcomes`), at most [`MAX_CODE_FIX_OUTCOMES_PER_RECORD`] each. A pull
/// request or run that names a security case or a Data Security issue, or carries a record
/// outside `ids`, is left out: nothing private crosses over.
pub async fn read_code_fix_outcomes(
    db: &PgService,
    reader: MemoryReader<'_>,
    project_id: Uuid,
    kind: MemorySubjectKind,
    ids: &[Uuid],
) -> HashMap<Uuid, Vec<CodeFixOutcome>> {
    match read_code_fix_outcomes_or_fail(db, reader, project_id, kind, ids).await {
        Ok(outcomes) => outcomes,
        Err(error) => {
            tracing::error!(%project_id, "AI: failed to load code-fix PR outcomes: {error}");
            HashMap::new()
        }
    }
}

async fn read_code_fix_outcomes_or_fail(
    db: &PgService,
    reader: MemoryReader<'_>,
    project_id: Uuid,
    kind: MemorySubjectKind,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<CodeFixOutcome>>, DbError> {
    let mut result = HashMap::new();
    if ids.is_empty() {
        return Ok(result);
    }
    let allowed: HashSet<String> = ids.iter().map(|id| id.to_string()).collect();
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert("pullRequestState".to_string(), json!("merged"));
    query.insert(
        "productionStatus".to_string(),
        json!({ "_type": "Includes", "value": ["Verified", "Regressed"] }),
    );
    let pull_requests = read_or_nothing(
        db,
        "AIAgentTaskPullRequest",
        query,
        select_of(&[
            "_id",
            "aiRunId",
            "pullRequestNumber",
            "title",
            "repoOrganizationName",
            "repoName",
            "pullRequestState",
            "productionStatus",
            "productionSummary",
            "productionStatusAt",
            "mergedAt",
            "createdAt",
            "carriedIncidentIds",
            "carriedAlertIds",
            "securityCaseId",
        ]),
        Some(("createdAt", "DESC")),
        MAX_CODE_FIX_PRS_READ,
        reader,
    )
    .await?;
    let mut valid: Vec<(&PgRow, CodeFixOutcome)> = Vec::new();
    let mut run_ids: Vec<Uuid> = Vec::new();
    for pull_request in &pull_requests {
        if id_at(pull_request, "securityCaseId").is_some()
            || has_disallowed_carried_records(pull_request, kind, &allowed)
        {
            continue;
        }
        let Some(outcome) = describe_code_fix_outcome(pull_request) else {
            continue;
        };
        if let Some(run_id) = id_at(pull_request, "aiRunId") {
            if !run_ids.contains(&run_id) {
                run_ids.push(run_id);
            }
        }
        valid.push((pull_request, outcome));
    }
    if valid.is_empty() {
        return Ok(result);
    }
    let column = kind.run_column();
    let mut subject_by_run: HashMap<Uuid, Uuid> = HashMap::new();
    if !run_ids.is_empty() {
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        query.insert("_id".to_string(), any_of(&run_ids));
        query.insert("runType".to_string(), json!("CodeFix"));
        query.insert(column.to_string(), any_of(ids));
        let runs = read_or_nothing(
            db,
            "AIRun",
            query,
            select_of(&[
                "_id",
                "triggeredByIncidentId",
                "triggeredByAlertId",
                "carriedIncidentIds",
                "carriedAlertIds",
                "triggeredByDataSecurityIssueId",
                "triggeredBySecurityCaseId",
            ]),
            None,
            u32::try_from(run_ids.len()).unwrap_or(u32::MAX),
            reader,
        )
        .await?;
        for run in &runs {
            if id_at(run, "triggeredByDataSecurityIssueId").is_some()
                || id_at(run, "triggeredBySecurityCaseId").is_some()
            {
                continue;
            }
            let (Some(run_id), Some(subject)) = (id_at(run, "_id"), id_at(run, column)) else {
                continue;
            };
            if !allowed.contains(&subject.to_string())
                || has_disallowed_carried_records(run, kind, &allowed)
            {
                continue;
            }
            subject_by_run.insert(run_id, subject);
        }
    }
    let mut collected: HashMap<Uuid, Vec<CodeFixOutcome>> = HashMap::new();
    for (pull_request, outcome) in valid {
        if let Some(run_id) = id_at(pull_request, "aiRunId") {
            if let Some(subject) = subject_by_run.get(&run_id) {
                collected.entry(*subject).or_default().push(outcome);
            }
            continue;
        }
        // A pull request opened from a chat names no run: only the records it carries.
        let carried = match kind {
            MemorySubjectKind::Incident => listed(pull_request, "carriedIncidentIds"),
            MemorySubjectKind::Alert => listed(pull_request, "carriedAlertIds"),
        };
        for id in carried {
            if let Some(subject) = (allowed.contains(&id))
                .then(|| Uuid::parse_str(&id).ok())
                .flatten()
            {
                collected.entry(subject).or_default().push(outcome.clone());
            }
        }
    }
    for (subject, outcomes) in collected {
        let selected = select_code_fix_outcomes(&outcomes, MAX_CODE_FIX_OUTCOMES_PER_RECORD);
        if !selected.is_empty() {
            result.insert(subject, selected);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn outcome(
        id: &str,
        number: Option<i64>,
        status: CodeFixOutcomeStatus,
        day: u32,
    ) -> CodeFixOutcome {
        CodeFixOutcome {
            pull_request_id: id.to_string(),
            pull_request_number: number,
            title: String::new(),
            repository: Some("acme/web".to_string()),
            status,
            production_summary: None,
            decided_at: DateTime::parse_from_rfc3339(&format!("2026-12-{day:02}T00:00:00Z"))
                .map(|at| at.with_timezone(&Utc))
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
            text: String::new(),
        }
    }

    #[test]
    fn a_fix_is_told_by_the_commands_that_ran_or_its_runbook() {
        let plan = json!({
            "commands": [
                {
                    "sequence": 1, "stepType": "Bash", "runnerId": "r", "runnerNameSnapshot": "r",
                    "command": "kubectl rollout restart deploy/api", "timeoutInMs": 1000,
                    "rationale": "x", "expectedEffect": "y", "policyVerdict": "AutoApproved",
                    "wasAutoExecuted": false, "execution": { "status": "Succeeded" }
                },
                {
                    "sequence": 2, "stepType": "Bash", "runnerId": "r", "runnerNameSnapshot": "r",
                    "command": "kubectl scale deploy/api --replicas=`4`", "timeoutInMs": 1000,
                    "rationale": "x", "expectedEffect": "y", "policyVerdict": "AutoApproved",
                    "wasAutoExecuted": false, "execution": { "status": "Succeeded" }
                },
                {
                    "sequence": 3, "stepType": "Bash", "runnerId": "r", "runnerNameSnapshot": "r",
                    "command": "kubectl delete pod x", "timeoutInMs": 1000,
                    "rationale": "x", "expectedEffect": "y", "policyVerdict": "AutoApproved",
                    "wasAutoExecuted": false, "execution": { "status": "Failed" }
                }
            ]
        });
        let fix = describe_fix_details(Some("CommandPlan"), None, Some(&plan));
        assert_eq!(
            fix.map(|fix| (fix.text, fix.commands.len())),
            Some((
                "ran `kubectl rollout restart deploy/api`; `kubectl scale deploy/api --replicas='4'`"
                    .to_string(),
                2
            ))
        );
        let runbook = describe_fix_details(Some("Runbook"), Some("Recycle the pool"), None);
        assert_eq!(
            runbook.map(|fix| (fix.text, fix.runbook_name)),
            Some((
                "ran the runbook \"Recycle the pool\"".to_string(),
                Some("Recycle the pool".to_string())
            ))
        );
        assert_eq!(describe_fix_details(Some("Runbook"), None, None), None);
        assert_eq!(describe_fix_details(Some("McpToolCalls"), None, None), None);
    }

    #[test]
    fn only_a_merged_pull_request_with_a_settled_check_is_an_outcome() {
        let merged = row(json!({
            "_id": "8a7b0f3e-1111-4222-8333-944444444444",
            "pullRequestNumber": 412,
            "title": "Recycle\nthe pool",
            "repoOrganizationName": "acme",
            "repoName": "web",
            "pullRequestState": "merged",
            "productionStatus": "Verified",
            "productionSummary": "Errors fell to zero",
            "productionStatusAt": "2026-12-10T08:00:00.000Z",
        }));
        let described = describe_code_fix_outcome(&merged);
        assert_eq!(
            described.as_ref().map(|outcome| outcome.text.as_str()),
            Some("PR #412 fixed this in production (\"Recycle the pool\" in acme/web) — Errors fell to zero")
        );
        assert_eq!(
            described.as_ref().map(|outcome| outcome.repository.clone()),
            Some(Some("acme/web".to_string()))
        );
        let watching = row(json!({ "pullRequestState": "merged", "productionStatus": "Watching" }));
        assert_eq!(describe_code_fix_outcome(&watching), None);
        let open = row(json!({ "pullRequestState": "open", "productionStatus": "Verified" }));
        assert_eq!(describe_code_fix_outcome(&open), None);
    }

    #[test]
    fn outcomes_keep_a_regression_beside_the_newest_fix() {
        let outcomes = vec![
            outcome("a", Some(1), CodeFixOutcomeStatus::Verified, 10),
            outcome("b", Some(2), CodeFixOutcomeStatus::Verified, 12),
            outcome("c", Some(3), CodeFixOutcomeStatus::Regressed, 5),
            outcome("d", Some(2), CodeFixOutcomeStatus::Verified, 11),
        ];
        let kept: Vec<String> = select_code_fix_outcomes(&outcomes, 2)
            .into_iter()
            .map(|outcome| outcome.pull_request_id)
            .collect();
        // "d" is the same pull request as "b" (acme/web#2), older: left out.
        assert_eq!(kept, vec!["b".to_string(), "c".to_string()]);
        assert!(select_code_fix_outcomes(&outcomes, 0).is_empty());
    }

    #[test]
    fn a_record_carried_from_elsewhere_keeps_a_pull_request_out() {
        let allowed: HashSet<String> = ["7e1e0000-0000-4000-8000-000000000001".to_string()]
            .into_iter()
            .collect();
        let alright =
            row(json!({ "carriedIncidentIds": ["7E1E0000-0000-4000-8000-000000000001"] }));
        assert!(!has_disallowed_carried_records(
            &alright,
            MemorySubjectKind::Incident,
            &allowed
        ));
        let other = row(json!({ "carriedIncidentIds": ["7e1e0000-0000-4000-8000-000000000002"] }));
        assert!(has_disallowed_carried_records(
            &other,
            MemorySubjectKind::Incident,
            &allowed
        ));
        let alert = row(json!({ "carriedAlertIds": ["7e1e0000-0000-4000-8000-000000000001"] }));
        assert!(has_disallowed_carried_records(
            &alert,
            MemorySubjectKind::Incident,
            &allowed
        ));
    }
}

#[cfg(test)]
#[path = "ai_memory_tests.rs"]
mod coverage_tests;
