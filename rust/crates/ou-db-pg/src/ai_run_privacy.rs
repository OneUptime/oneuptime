//! What of OneUptime AI's runs, and of what they made, a reader may read - Node's
//! `AIRunPrivacyFilter` and `AIRunOutputReadFilter` (#9155, #9165, #9186, #10456).
//!
//! AI runs mix two kinds of row. A chat is personal: only the person who asked reads it, not
//! even Project Owners and Project Admins. A code fix is the project's. A run OneUptime starts by
//! itself - an investigation, the runs that work out and apply a fix - is read where its record
//! is, and a security case's by no one: the case's own page tells those who read the case what it
//! found. Whatever its kind, a run about a private incident or alert - by the keys
//! it names it by, a fix proposed for one, or the task it is a turn of - is read only by those
//! who see that record, and one carrying a record that is gone only by those who see every
//! private record. A Data Security fix task is read only by those who read Data Security issues.
//! A run for an AI insight, an exception or a service is read only by those who read that, by the
//! owners and labels that hold for it; where the insight or the exception is gone, only by those
//! who see every record of the project. The exceptions and monitors that people add to a task's
//! requests, and the services whose logs or profiles they add, hold the whole task the same way.
//! Work on a pull request that OneUptime AI opened (a review, a revision, a repair of its CI) is
//! held to what the pull request carries and to what the run that opened it is for.
//! What a run of OneUptime's own reads for everybody who reads its report is held to all of this
//! ([`crate::read_audience`]).
//!
//! What a run made is read through it: a pull request OneUptime AI opened (`aiRunId`) only by
//! those who may read the run, and a row carrying incidents or alerts in lists of its own (a pull
//! request opened from a chat) only by those who see every record it carries.
//!
//! The conditions are written on the row aliased `alias`, as a lookup of each record a row names
//! by its primary key, so a read never gathers every run or record the reader may read first.
//! `PgService` holds the reads to them through the tables' hooks (`ScopePredicate::AiRun`), and
//! the Code pages' own statements write them in (`ou-ai`).
//!
//! Data Security issues are read as Node reads them (`getDataSecurityIssueReadScope`): a reader
//! who may read every issue reads every run about one; one who may read none reads none; and one
//! whose Data Security permission is held to labels or to owned data stores reads a fix task
//! whose every issue they may read - the issue it is for, the issues in its context, and those
//! that name it as their fix - as the API holds their reads of the issues themselves.

use crate::metadata::{find_table, operational_wildcard_for};
use crate::props::{
    DatabaseRequestType, DbError, InteractionProps, PermissionScope, UserPermission,
};
use crate::query::{ParamBinder, ScopePredicate, SqlParam};
use crate::rbac::RbacEngine;
use crate::read_audience::ReadAudience;
use crate::record_privacy::{
    compile_named_one_row, private_record_columns, should_bypass_record_privacy, PrivateRecordKind,
    ALERT, INCIDENT,
};
use ou_schema_ir::PgTableDescriptor;
use uuid::Uuid;

/// The kinds of run that are the project's (`PROJECT_WIDE_RUNS`).
pub const PROJECT_WIDE_RUNS: [&str; 1] = ["CodeFix"];

/// The kinds of run OneUptime starts by itself, which no person asked for
/// (`RUNS_ONEUPTIME_STARTS`).
pub const RUNS_ONEUPTIME_STARTS: [&str; 4] = [
    "Investigation",
    "RemediationPlan",
    "RemediationExecution",
    "SecurityCaseResponse",
];

/// The column a reply names the task it answers by (`AI_RUN_TASK_KEY`).
const TASK_KEY: &str = "codeTaskId";

/// What a carried id is read as, before it is compared with a record's (`CARRIED_ID_PATTERN`).
const CARRIED_ID_PATTERN: &str = "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";

/// The records a run names in a column of its own (`AI_RUN_RECORD_KEYS`).
const RECORD_KEYS: [(&str, PrivateRecordKind); 2] = [
    ("triggeredByIncidentId", INCIDENT),
    ("triggeredByAlertId", ALERT),
];

/// The parts of a record a run names (`AI_RUN_PART_KEYS`).
const PART_KEYS: [(&str, &str); 1] = [(
    "triggeredByAutoRemediationSuggestionId",
    "AutoRemediationSuggestion",
)];

/// The records a row carries in lists of its own (`AI_RUN_CARRIED_KEYS`).
pub const CARRIED_KEYS: [(&str, PrivateRecordKind); 2] =
    [("carriedIncidentIds", INCIDENT), ("carriedAlertIds", ALERT)];

/// Where a run names what it is for, beside the records above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubjectKey {
    /// In a column of its own.
    Column(&'static str),
    /// In its task's context: the service whose logs, traces or speed a fix improves.
    Service,
    /// In what a person added to a request, on any turn of the run's task: the types of the
    /// entries, and the key they name the record by.
    Added(&'static [&'static str], &'static str),
}

/// What a run may be for, or may carry, that is read by its owners and labels, and its table.
const SUBJECTS: [(SubjectKey, &str); 6] = [
    (SubjectKey::Column("triggeredByAiInsightId"), "AIInsight"),
    (
        SubjectKey::Column("triggeredByTelemetryExceptionId"),
        "TelemetryException",
    ),
    (SubjectKey::Service, "Service"),
    (
        SubjectKey::Added(&["Exception"], "recordId"),
        "TelemetryException",
    ),
    (SubjectKey::Added(&["Monitor"], "recordId"), "Monitor"),
    (
        SubjectKey::Added(&["Logs", "Profile"], "serviceId"),
        "Service",
    ),
];

/// The entries of a request that name one of these, in its `taskContext` (a jsonpath). The index
/// `IDX_AI_RUN_TASK_NAMES_ADDED` finds the turns with one by their task, by this very text.
const ADDED_ENTRIES: &str = "$.request.context[*] ? (@.type == \"Exception\" || \
     @.type == \"Monitor\" || @.type == \"Logs\" || @.type == \"Profile\")";

/// Where a run that works on a pull request keeps its number, in its `taskContext`: by whether
/// its host is GitHub or another.
const PULL_REQUEST_NUMBERS: [&str; 2] = [
    "{github,pullRequestNumber}",
    "{codeHostPullRequest,pullRequestNumber}",
];

/// The table of the runs.
const RUN_TABLE: &str = "AIRun";

/// The table of the pull requests that OneUptime AI opened.
const PULL_REQUEST_TABLE: &str = "AIAgentTaskPullRequest";

/// The tables whose rows are read through a run: who reads one may hold no role that reads the
/// table of what the run is for, as a Viewer holds none for AI insights.
const READ_THROUGH_RUNS: [&str; 3] = [RUN_TABLE, PULL_REQUEST_TABLE, "RunnerJob"];

/// The recipes that fix a Data Security issue (`DATA_SECURITY_FIX_TASK_TYPES`).
const DATA_SECURITY_FIX_TASK_TYPES: [&str; 2] =
    ["FixInfrastructureCode", "FixSensitiveDataInTelemetry"];

/// Who reads Data Security issues (`DataSecurityIssue`'s read permissions).
const DATA_SECURITY_ISSUE_READERS: [&str; 6] = [
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataSecurityIssue",
];

/// What the conditions read of who reads, taken from their props when the read is asked.
#[derive(Debug, Clone, PartialEq)]
pub struct AiRunReader {
    /// The person who reads; `None` for one who is no person (an API key), who asked for no run.
    pub user_id: Option<Uuid>,
    /// Whether they read every run: OneUptime itself, or a server admin.
    pub reads_every_run: bool,
    /// Whether they see every private incident and alert of the project
    /// (`shouldBypassRecordPrivacy`).
    pub sees_every_private_record: bool,
    /// Whether they read every Data Security issue of the project
    /// (`getDataSecurityIssueReadScope` is `all`).
    pub reads_every_data_security_issue: bool,
    /// For one who reads some of the project's Data Security issues and not every one
    /// (`getDataSecurityIssueReadScope` is `labelled`): the labels and owners of an issue's data
    /// store that hold their reads of it. `None` for one who reads every issue, or none.
    pub readable_data_security_issues: Option<LabelledIssueScope>,
    /// What a run may be for that keeps some runs from them.
    held_subjects: Vec<HeldSubject>,
}

impl AiRunReader {
    /// What the conditions read of `props`.
    pub fn of(props: &InteractionProps) -> Self {
        let data_security = data_security_issue_read_scope(props);
        Self {
            user_id: props
                .user_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok()),
            reads_every_run: props.is_root || props.is_master_admin,
            sees_every_private_record: should_bypass_record_privacy(props),
            reads_every_data_security_issue: data_security == DataSecurityIssueReadScope::All,
            readable_data_security_issues: match data_security {
                DataSecurityIssueReadScope::Labelled(scope) => Some(scope),
                DataSecurityIssueReadScope::All | DataSecurityIssueReadScope::None => None,
            },
            held_subjects: held_subjects(props),
        }
    }

    /// Everybody `audience` is for, as far as what a run is for keeps it from some of them. The
    /// incidents, alerts and other records a run names are the audience's own to weigh.
    fn of_audience(audience: &ReadAudience) -> Self {
        let reads = |table: &str| find_table(table).map(|table| audience.conditions(table));
        Self {
            user_id: None,
            reads_every_run: false,
            sees_every_private_record: true,
            reads_every_data_security_issue: true,
            readable_data_security_issues: None,
            held_subjects: subjects_held_by(reads, false),
        }
    }
}

/// Something a run may be for, of which a reader does not read every one.
#[derive(Debug, Clone, PartialEq)]
struct HeldSubject {
    key: SubjectKey,
    table: &'static str,
    /// What one must meet for the reader to read it. `None` when they read none.
    reads: Option<Vec<ScopePredicate>>,
}

impl HeldSubject {
    /// The run aliased `alias` is for none of these, or for one there is that the reader reads.
    /// `None` for what a person adds to a request ([`added_condition`]).
    fn condition(&self, alias: &str, binder: &mut ParamBinder) -> Result<Option<String>, DbError> {
        let named = match self.key {
            SubjectKey::Column(column) => format!("{alias}.\"{column}\""),
            SubjectKey::Service => format!(
                "CASE WHEN {alias}.\"codeFixTaskType\" IN ('ImproveLogging', 'ImproveTracing', \
                 'FixPerformance') THEN {} END",
                id_in_text(&format!("({alias}.\"taskContext\"->>'telemetryServiceId')"))
            ),
            SubjectKey::Added(..) => return Ok(None),
        };
        Ok(Some(match self.is_read(&named, binder)? {
            Some(is_read) => format!("({named} IS NULL OR {is_read})"),
            None => format!("{named} IS NULL"),
        }))
    }

    /// The entry `entry` (its SQL) of a request names one of these that is not there, or that
    /// the reader does not read. `None` for what a request holds elsewhere.
    fn is_held_in(&self, entry: &str, binder: &mut ParamBinder) -> Result<Option<String>, DbError> {
        let SubjectKey::Added(types, key) = self.key else {
            return Ok(None);
        };
        let named = id_in_text(&format!("({entry}->>'{key}')"));
        let types = types.join("', '");
        let mut held = format!("({entry}->>'type') IN ('{types}') AND {named} IS NOT NULL");
        if let Some(is_read) = self.is_read(&named, binder)? {
            held.push_str(&format!(" AND NOT {is_read}"));
        }
        Ok(Some(format!("({held})")))
    }

    /// The one whose id is `named` (its SQL) is there, and the reader reads it. `None` for one
    /// who reads none.
    fn is_read(&self, named: &str, binder: &mut ParamBinder) -> Result<Option<String>, DbError> {
        let Some(reads) = &self.reads else {
            return Ok(None);
        };
        let subject = binder.next_alias("airsubject");
        let mut readable =
            format!("{subject}.\"_id\" = {named} AND {subject}.\"deletedAt\" IS NULL");
        for condition in reads {
            readable.push_str(" AND ");
            readable.push_str(&condition.compile_one_row(&subject, binder)?);
        }
        Ok(Some(one_row_exists(&format!(
            "SELECT 1 FROM \"{}\" {subject} WHERE {readable}",
            self.table
        ))))
    }
}

/// What a run may be for, as far as it keeps runs from `props`. An insight, an exception or a
/// monitor that is gone keeps them from all but those who see every record of the project, as
/// what the run tells of it stays; a service that is gone, from those who do not read every
/// service.
fn held_subjects(props: &InteractionProps) -> Vec<HeldSubject> {
    subjects_held_by(
        |table| subject_reads(props, table),
        should_bypass_record_privacy(props),
    )
}

/// The same for whoever reads of each table what `reads_of` says.
fn subjects_held_by(
    reads_of: impl Fn(&str) -> Option<Vec<ScopePredicate>>,
    sees_what_is_gone: bool,
) -> Vec<HeldSubject> {
    SUBJECTS
        .iter()
        .filter_map(|&(key, table)| {
            let reads = reads_of(table);
            let reads_each = reads.as_ref().is_some_and(Vec::is_empty);
            let holds = !reads_each || (table != "Service" && !sees_what_is_gone);
            holds.then_some(HeldSubject { key, table, reads })
        })
        .collect()
}

/// What the reads of `table` by `props` are held to: by the roles that read the table or, for
/// one who holds none of them, by those that read what is read through a run. `None` for one who
/// reads none of it.
fn subject_reads(props: &InteractionProps, table: &str) -> Option<Vec<ScopePredicate>> {
    if props.is_root || props.is_master_admin {
        return Some(Vec::new());
    }
    let tenant = props
        .normalized_tenant_id()
        .filter(|_| !props.is_multi_tenant_request)?;
    let table = find_table(table)?;
    let held = RbacEngine::held_permissions_for(props, Some(&tenant));
    let read = DatabaseRequestType::Read;
    let of_table = table.read_permissions();
    if held.find_table_wide_block(of_table).is_some() {
        return None;
    }
    let wildcard = operational_wildcard_for(table, read);
    let through_runs: Vec<&str> = READ_THROUGH_RUNS
        .iter()
        .filter_map(|table| find_table(table))
        .flat_map(|table| table.read_permissions())
        .copied()
        .collect();
    let by = if held.is_granted_any(of_table, wildcard) {
        (of_table, wildcard)
    } else if held.is_granted_any(&through_runs, None) {
        (through_runs.as_slice(), None)
    } else {
        return None;
    };
    Some(RbacEngine::record_scope_predicates_by(
        table, props, read, &held, by,
    ))
}

/// The id that `text` (its SQL) is; `NULL` for a text that is none.
fn id_in_text(text: &str) -> String {
    format!(
        "CASE WHEN char_length({text}) = 36 AND {text} ~* '{CARRIED_ID_PATTERN}' THEN \
         CAST({text} AS uuid) END"
    )
}

/// What a read of `table` for everybody `audience` is for is held to beside the audience's own
/// condition: of the AI runs, those for nothing, or for something all of them may read.
pub(crate) fn condition_for_audience(
    audience: &ReadAudience,
    table: &PgTableDescriptor,
) -> Option<ScopePredicate> {
    (table.table_name == RUN_TABLE)
        .then(|| ScopePredicate::AiRun(AiRunCondition::About(AiRunReader::of_audience(audience))))
}

/// A rule on rows about OneUptime AI's runs (`ScopePredicate::AiRun`).
#[derive(Debug, Clone, PartialEq)]
pub enum AiRunCondition {
    /// The AI runs themselves the reader may read (`applyAIRunPrivacyFilter`): the project's code
    /// fixes and their own runs, each about nothing they may not see.
    Run(AiRunReader),
    /// The rows whose `column` names no AI run, or one the reader may read (`applyToRunKey`).
    NamesReadableRun {
        /// The column naming the run.
        column: String,
        /// Who reads.
        reader: AiRunReader,
    },
    /// The rows carrying no incident or alert the reader does not see (`applyToCarriedKeys`).
    CarriesSeenRecords(AiRunReader),
    /// The AI runs about nothing the reader may not see, whoever asked for them.
    About(AiRunReader),
    /// The rows whose `column` names an AI run, and those that `kind_column` does not call
    /// `kind`: what is made for a run, and names none, does not say who may read it.
    NamesRunOfKind {
        /// The column naming the run.
        column: String,
        /// The column with the kind of a row.
        kind_column: String,
        /// The kind that is made for a run.
        kind: String,
    },
}

impl AiRunCondition {
    /// The condition on the row aliased `alias`.
    pub fn compile(&self, alias: &str, binder: &mut ParamBinder) -> Result<String, DbError> {
        let condition = match self {
            Self::Run(reader) => readable_run_row_sql(alias, reader, binder)?,
            Self::NamesReadableRun { column, reader } => {
                let key = format!("{alias}.{}", crate::query::quote_ident(column)?);
                readable_runs_sql(&key, reader, binder)?
            }
            Self::CarriesSeenRecords(reader) => carried_records_sql(alias, reader, binder)?,
            Self::About(reader) => run_about_sql(alias, reader, binder)?,
            Self::NamesRunOfKind {
                column,
                kind_column,
                kind,
            } => {
                let run = crate::query::quote_ident(column)?;
                let kind_column = crate::query::quote_ident(kind_column)?;
                let kind = binder.push(SqlParam::Text(kind.clone()));
                Some(format!(
                    "({alias}.{kind_column} IS DISTINCT FROM {kind}::text OR {alias}.{run} IS NOT NULL)"
                ))
            }
        };
        Ok(condition.unwrap_or_else(|| "TRUE".to_string()))
    }
}

/// What a read of the AI runs themselves is held to (`applyAIRunPrivacyFilter`): the runs the
/// reader may read - the project's code fixes and their own - about nothing they do not see.
/// `None` for one who reads every run.
pub fn readable_run_row_sql(
    alias: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    if reader.reads_every_run {
        return Ok(None);
    }
    let project_wide = binder.push(SqlParam::TextArray(
        PROJECT_WIDE_RUNS.iter().map(ToString::to_string).collect(),
    ));
    let mut read_by = vec![format!("{alias}.\"runType\" = ANY({project_wide}::text[])")];
    if let Some(user) = reader.user_id {
        let asker = binder.push(SqlParam::Uuid(user));
        read_by.push(format!("{alias}.\"userId\" = {asker}"));
    }
    let mut conditions = vec![format!("({})", read_by.join(" OR "))];
    conditions.extend(run_about_sql(alias, reader, binder)?);
    Ok(Some(format!("({})", conditions.join(" AND "))))
}

/// `getRunAboutSql`: what the run aliased `alias` must meet for the reader to read it - about no
/// private record they do not see and no Data Security issue they may not read. `None` when
/// nothing keeps a run from them.
pub fn run_about_sql(
    alias: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    let conditions = about_conditions(alias, reader, binder)?;
    Ok((!conditions.is_empty()).then(|| format!("({})", conditions.join(" AND "))))
}

/// Renders a one-row existence check `((SELECT 1 ... LIMIT 1) IS NOT NULL)` so PostgreSQL
/// plans each subquery once instead of multiplying planner memory across nested `OR` branches.
fn one_row_exists(select_body: &str) -> String {
    format!("(({select_body} LIMIT 1) IS NOT NULL)")
}

/// Renders a one-row absence check `((SELECT 1 ... LIMIT 1) IS NULL)` so PostgreSQL plans
/// each subquery once instead of multiplying planner memory across nested `OR` branches.
fn one_row_not_exists(select_body: &str) -> String {
    format!("(({select_body} LIMIT 1) IS NULL)")
}

/// Those conditions, each by itself: `own_conditions` applied once across the run, its task,
/// and the opener (and opener's task) of any pull request it works on; what any such pull
/// request carries; and what people added to any turn of the run's or opener's task.
fn about_conditions(
    alias: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Vec<String>, DbError> {
    let mut conditions = Vec::new();
    conditions.extend(unified_own_condition(alias, reader, binder)?);
    conditions.extend(pull_request_carried_condition(alias, reader, binder)?);
    conditions.extend(added_condition(alias, reader, binder)?);
    Ok(conditions)
}

/// `getReadableRunsSql`: what a row naming a run in `key` (its SQL) must meet for the reader to
/// read it - it names none, or one they may read. `None` for one who reads every run.
pub fn readable_runs_sql(
    key: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    if reader.reads_every_run {
        return Ok(None);
    }
    let run = binder.next_alias("airrun");
    let project_wide = binder.push(SqlParam::TextArray(
        PROJECT_WIDE_RUNS.iter().map(ToString::to_string).collect(),
    ));
    let started_by_oneuptime = binder.push(SqlParam::TextArray(
        RUNS_ONEUPTIME_STARTS
            .iter()
            .map(ToString::to_string)
            .collect(),
    ));
    let mut read_by = vec![
        format!("{run}.\"runType\" = ANY({project_wide}::text[])"),
        // A security case is not read by everybody who reads what names a run: its runs are kept
        // from them all, as they are kept from a read of the runs themselves.
        format!(
            "({run}.\"userId\" IS NULL AND {run}.\"triggeredBySecurityCaseId\" IS NULL AND \
             {run}.\"runType\" = ANY({started_by_oneuptime}::text[]))"
        ),
    ];
    if let Some(user) = reader.user_id {
        let asker = binder.push(SqlParam::Uuid(user));
        read_by.push(format!("{run}.\"userId\" = {asker}"));
    }
    let mut conditions = vec![format!("({})", read_by.join(" OR "))];
    conditions.extend(about_conditions(&run, reader, binder)?);
    let readable = one_row_exists(&format!(
        "SELECT 1 FROM \"{RUN_TABLE}\" {run} WHERE {run}.\"_id\" = {key} AND {}",
        conditions.join(" AND ")
    ));
    Ok(Some(format!("({key} IS NULL OR {readable})")))
}

/// `getCarriedRecordsSql`: the records the row aliased `alias` carries are each one the reader
/// may read. `None` for one who sees every private record.
pub fn carried_records_sql(
    alias: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    if reader.sees_every_private_record {
        return Ok(None);
    }
    let mut conditions = Vec::new();
    for (column, kind) in CARRIED_KEYS {
        conditions.push(carried_condition(alias, column, kind, reader, binder)?);
    }
    Ok(Some(format!("({})", conditions.join(" AND "))))
}

/// The conditions on the columns of the run itself (`writeOwnConditions`).
fn own_conditions(
    alias: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Vec<String>, DbError> {
    let mut conditions = Vec::new();
    if !reader.sees_every_private_record {
        for (column, kind) in RECORD_KEYS {
            conditions.push(record_condition(alias, column, kind, reader, binder)?);
        }
        for (column, part_table) in PART_KEYS {
            conditions.push(part_condition(alias, column, part_table, reader, binder)?);
        }
        for (column, kind) in CARRIED_KEYS {
            conditions.push(carried_condition(alias, column, kind, reader, binder)?);
        }
    }
    if !reader.reads_every_data_security_issue {
        conditions.push(match &reader.readable_data_security_issues {
            Some(issue) => readable_data_security_condition(alias, issue, binder)?,
            None => no_data_security_condition(alias, binder),
        });
    }
    for subject in &reader.held_subjects {
        conditions.extend(subject.condition(alias, binder)?);
    }
    Ok(conditions)
}

/// Applies `own_conditions` once to every run governing `alias`: `alias` itself, its task
/// (`codeTaskId`), and the opening run (`aiRunId`) and that opener's task of any pull request
/// that `alias` or its task works on. Writing `own_conditions` once instead of four times keeps
/// the SQL size and PostgreSQL planning memory small.
fn unified_own_condition(
    alias: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    let chk = binder.next_alias("airchk");
    let own = own_conditions(&chk, reader, binder)?;
    if own.is_empty() {
        return Ok(None);
    }
    let ids = binder.next_alias("airids");
    let turn = binder.next_alias("airturn");
    let pr = binder.next_alias("airpull");
    let turn2 = binder.next_alias("airturn");
    let pr2 = binder.next_alias("airpull");
    let opener = binder.next_alias("airopen");
    let alias_pr_num = pull_request_number(alias);
    let turn_pr_num = pull_request_number(&turn);
    let turn2_pr_num = pull_request_number(&turn2);
    let has_pr_scope =
        format!("({alias}.\"{TASK_KEY}\" IS NOT NULL OR {alias_pr_num} IS NOT NULL)");
    let run_ids = format!(
        "SELECT {alias}.\"_id\" AS \"id\" \
         UNION ALL \
         SELECT {alias}.\"{TASK_KEY}\" WHERE {alias}.\"{TASK_KEY}\" IS NOT NULL \
         UNION ALL \
         SELECT {pr}.\"aiRunId\" FROM \"{RUN_TABLE}\" {turn} \
         INNER JOIN \"{PULL_REQUEST_TABLE}\" {pr} \
         ON {pr}.\"codeRepositoryId\" = {turn}.\"codeRepositoryId\" \
         AND {pr}.\"projectId\" = {turn}.\"projectId\" \
         AND {pr}.\"pullRequestNumber\" = {turn_pr_num} \
         WHERE {has_pr_scope} AND {turn}.\"_id\" IN ({alias}.\"_id\", {alias}.\"{TASK_KEY}\") \
         AND {pr}.\"aiRunId\" IS NOT NULL \
         UNION ALL \
         SELECT {opener}.\"{TASK_KEY}\" FROM \"{RUN_TABLE}\" {turn2} \
         INNER JOIN \"{PULL_REQUEST_TABLE}\" {pr2} \
         ON {pr2}.\"codeRepositoryId\" = {turn2}.\"codeRepositoryId\" \
         AND {pr2}.\"projectId\" = {turn2}.\"projectId\" \
         AND {pr2}.\"pullRequestNumber\" = {turn2_pr_num} \
         INNER JOIN \"{RUN_TABLE}\" {opener} ON {opener}.\"_id\" = {pr2}.\"aiRunId\" \
         AND {opener}.\"projectId\" = {pr2}.\"projectId\" \
         WHERE {has_pr_scope} AND {turn2}.\"_id\" IN ({alias}.\"_id\", {alias}.\"{TASK_KEY}\") \
         AND {opener}.\"{TASK_KEY}\" IS NOT NULL"
    );
    let unreadable = one_row_not_exists(&format!(
        "SELECT 1 FROM \"{RUN_TABLE}\" {chk} WHERE {chk}.\"_id\" = {ids}.\"id\" AND {}",
        own.join(" AND ")
    ));
    Ok(Some(one_row_not_exists(&format!(
        "SELECT 1 FROM ({run_ids}) AS {ids} WHERE {unreadable}"
    ))))
}

/// What a pull request that `alias` or its task works on carries in its own incident/alert lists.
/// `None` for a reader who sees every private record.
fn pull_request_carried_condition(
    alias: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    let pull_request = binder.next_alias("airpull");
    let Some(carried) = carried_records_sql(&pull_request, reader, binder)? else {
        return Ok(None);
    };
    let turn = binder.next_alias("airturn");
    let no_unreadable = one_row_not_exists(&format!(
        "SELECT 1 FROM \"{RUN_TABLE}\" {turn} INNER JOIN \"{PULL_REQUEST_TABLE}\" {pull_request} \
         ON {pull_request}.\"codeRepositoryId\" = {turn}.\"codeRepositoryId\" AND \
         {pull_request}.\"pullRequestNumber\" = {} WHERE {turn}.\"_id\" IN ({alias}.\"_id\", \
         {alias}.\"{TASK_KEY}\") AND ({carried}) IS NOT TRUE",
        pull_request_number(&turn)
    ));
    // Most runs are no reply and work on no pull request: they need no search.
    Ok(Some(format!(
        "(({alias}.\"{TASK_KEY}\" IS NULL AND {} IS NULL) OR {no_unreadable})",
        pull_request_number(alias),
    )))
}

/// No turn of the task `alias` belongs to, nor of the task of the run that opened any pull
/// request `alias` works on, was given something the reader does not read: a task shows all its
/// turns. Written once across both tasks. `None` when none of it is kept from them.
fn added_condition(
    alias: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    let is_added = |subject: &&HeldSubject| matches!(subject.key, SubjectKey::Added(..));
    if !reader
        .held_subjects
        .iter()
        .any(|subject| is_added(&subject))
    {
        return Ok(None);
    }
    let tasks = binder.next_alias("airtasks");
    let turn = binder.next_alias("airturn");
    let entry = binder.next_alias("airentry");
    let pr_turn = binder.next_alias("airprturn");
    let pr = binder.next_alias("airpull");
    let opener = binder.next_alias("airopen");
    let mut held = Vec::new();
    for subject in reader.held_subjects.iter().filter(is_added) {
        held.extend(subject.is_held_in(&format!("{entry}.\"added\""), binder)?);
    }
    let task_of = |run: &str| format!("COALESCE({run}.\"{TASK_KEY}\", {run}.\"_id\")");
    let has_pr_scope = format!(
        "({alias}.\"{TASK_KEY}\" IS NOT NULL OR {} IS NOT NULL)",
        pull_request_number(alias)
    );
    let task_ids = format!(
        "SELECT {} AS \"task_id\" \
         UNION ALL \
         SELECT {} FROM \"{RUN_TABLE}\" {pr_turn} \
         INNER JOIN \"{PULL_REQUEST_TABLE}\" {pr} \
         ON {pr}.\"codeRepositoryId\" = {pr_turn}.\"codeRepositoryId\" \
         AND {pr}.\"projectId\" = {pr_turn}.\"projectId\" \
         AND {pr}.\"pullRequestNumber\" = {} \
         LEFT JOIN \"{RUN_TABLE}\" {opener} ON {opener}.\"_id\" = {pr}.\"aiRunId\" \
         AND {opener}.\"projectId\" = {pr}.\"projectId\" \
         WHERE {has_pr_scope} AND {pr_turn}.\"_id\" IN ({alias}.\"_id\", {alias}.\"{TASK_KEY}\") \
         AND {pr}.\"aiRunId\" IS NOT NULL",
        task_of(alias),
        task_of(&opener),
        pull_request_number(&pr_turn),
    );
    let has_held_entry = one_row_exists(&format!(
        "SELECT 1 FROM jsonb_path_query({turn}.\"taskContext\", '{ADDED_ENTRIES}') AS \
         {entry}(\"added\") WHERE {}",
        held.join(" OR ")
    ));
    let has_held_turn = one_row_exists(&format!(
        "SELECT 1 FROM \"{RUN_TABLE}\" {turn} WHERE {} = {tasks}.\"task_id\" AND \
         {turn}.\"taskContext\" @? '{ADDED_ENTRIES}' AND {has_held_entry}",
        task_of(&turn),
    ));
    Ok(Some(one_row_not_exists(&format!(
        "SELECT 1 FROM ({task_ids}) AS {tasks} WHERE ({tasks}.\"task_id\" IS NULL OR \
         {has_held_turn})"
    ))))
}

/// The number of the pull request that the run aliased `run` works on; `NULL` for none.
fn pull_request_number(run: &str) -> String {
    let named = PULL_REQUEST_NUMBERS.map(|path| format!("{run}.\"taskContext\" #>> '{path}'"));
    let named = format!("COALESCE({})", named.join(", "));
    format!("CASE WHEN {named} ~ '^[0-9]{{1,9}}$' THEN CAST({named} AS integer) END")
}

/// A record the run names in `column` (`getRecordKeyCondition`): none, or one there is that the
/// reader may read.
fn record_condition(
    alias: &str,
    column: &str,
    kind: PrivateRecordKind,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let named = format!("{alias}.\"{column}\"");
    let record = binder.next_alias("airrec");
    let readable = readable_named(kind, alias, column, reader, binder)?;
    let exists = one_row_exists(&format!(
        "SELECT 1 FROM \"{}\" {record} WHERE {record}.\"_id\" = {named}",
        kind.table
    ));
    Ok(format!("({named} IS NULL OR ({exists} AND {readable}))"))
}

/// A part of a record the run names in `column` (`getPartKeyCondition`): none, or one whose
/// records the reader may each read.
fn part_condition(
    alias: &str,
    column: &str,
    part_table: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let named = format!("{alias}.\"{column}\"");
    let part = binder.next_alias("airpart");
    let mut seen = String::new();
    for record_column in private_record_columns(part_table) {
        let readable = readable_named(
            record_column.kind,
            &part,
            record_column.column,
            reader,
            binder,
        )?;
        seen.push_str(&format!(" AND {readable}"));
    }
    let exists = one_row_exists(&format!(
        "SELECT 1 FROM \"{part_table}\" {part} WHERE {part}.\"_id\" = {named}{seen}"
    ));
    Ok(format!("({named} IS NULL OR {exists})"))
}

/// The records the row carries in the list `column` (`getCarriedKeyCondition`): every id in it
/// is one of a record there is that the reader may read.
fn carried_condition(
    alias: &str,
    column: &str,
    kind: PrivateRecordKind,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let list = format!("{alias}.\"{column}\"");
    let entry = binder.next_alias("airentry");
    let ids = binder.next_alias("airids");
    let record = binder.next_alias("aircarried");
    let readable = readable_named(kind, &ids, "id", reader, binder)?;
    let elements = format!(
        "CASE WHEN jsonb_typeof({list}) = 'array' THEN {list} ELSE CAST('[]' AS jsonb) END"
    );
    let as_id = id_in_text(&format!("{entry}.\"value\""));
    let exists = one_row_exists(&format!(
        "SELECT 1 FROM \"{}\" {record} WHERE {record}.\"_id\" = {ids}.\"id\"",
        kind.table
    ));
    let no_unreadable = one_row_not_exists(&format!(
        "SELECT 1 FROM (SELECT {as_id} AS \"id\" FROM jsonb_array_elements_text({elements}) AS \
         {entry}(\"value\")) AS {ids} WHERE NOT ({ids}.\"id\" IS NOT NULL AND {exists} AND \
         {readable})"
    ));
    Ok(format!("({list} IS NULL OR {no_unreadable})"))
}

/// `PrivateRecordReadFilter.getOptionalRecordReadRaw` on `column` of the row aliased `alias`: it
/// names no record of `kind` that is private and unseen by the reader.
fn readable_named(
    kind: PrivateRecordKind,
    alias: &str,
    column: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if reader.sees_every_private_record {
        return Ok("TRUE".to_string());
    }
    compile_named_one_row(kind, alias, column, reader.user_id, binder)
}

/// Whether `props` reads every Data Security issue of the project
/// (`getDataSecurityIssueReadScope` is `all`): OneUptime itself and a server admin, and a member
/// holding a Data Security read permission on every issue - not held to labels or to the records
/// they own.
pub fn reads_every_data_security_issue(props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let Some(tenant) = props
        .tenant_id
        .as_deref()
        .filter(|_| !props.is_multi_tenant_request)
    else {
        return false;
    };
    let Some(access) = props.tenant_access(tenant) else {
        return false;
    };
    let rows: Vec<_> = access
        .permissions
        .iter()
        .filter(|row| DATA_SECURITY_ISSUE_READERS.contains(&row.permission.as_str()))
        .collect();
    let is_held = rows.iter().any(|row| row.is_allow_row());
    let is_blocked = rows
        .iter()
        .any(|row| row.is_block_row() && !row.has_labels());
    let is_narrowed = rows
        .iter()
        .any(|row| row.has_labels() || row.scope == Some(PermissionScope::Owned));
    is_held && !is_blocked && !is_narrowed
}

/// How much of the project's Data Security issues a reader reads (`DataSecurityIssueReadScope`).
#[derive(Debug, Clone, PartialEq)]
pub enum DataSecurityIssueReadScope {
    /// Every one.
    All,
    /// None.
    None,
    /// Those of the data stores their grants and blocks of labels, and their owned grants, reach.
    Labelled(LabelledIssueScope),
}

/// What reaches an issue for a reader held to labels or to what they own (Node's `labelled`
/// scope): an issue is of a data store, and is read where the store is - its labels, its owners.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelledIssueScope {
    /// The labels their grants are held to: a store with one of them is theirs to read.
    pub granted_label_ids: Vec<Uuid>,
    /// The labels they are blocked from: a store with one of them is not.
    pub blocked_label_ids: Vec<Uuid>,
    /// The teams of their grants scoped to Owned, when they have one: a store this reader or one
    /// of these teams owns is theirs to read.
    pub owned_team_ids: Option<Vec<Uuid>>,
    /// Who reads, for the stores they own themselves.
    pub user_id: Option<Uuid>,
}

/// The ids among `ids`, each once, in order.
fn label_uuids<'a>(ids: impl Iterator<Item = &'a String>) -> Vec<Uuid> {
    let mut found: Vec<Uuid> = ids
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// How much of the project's Data Security issues `props` reads (`getDataSecurityIssueReadScope`):
/// every one for OneUptime, a server admin, and a member whose Data Security read permission
/// reaches the whole project; none for one who may not read the table, or reads across projects;
/// and otherwise the issues of the data stores their label grants, owned grants and label blocks
/// reach (`AccessControlPermission.getLabelGrantForModel`, `ReadPermission.getBlockedLabelIds`).
pub fn data_security_issue_read_scope(props: &InteractionProps) -> DataSecurityIssueReadScope {
    if reads_every_data_security_issue(props) {
        return DataSecurityIssueReadScope::All;
    }
    let (Some(tenant), Some(table)) = (
        props
            .tenant_id
            .as_deref()
            .filter(|_| !props.is_multi_tenant_request),
        find_table("DataSecurityIssue"),
    ) else {
        return DataSecurityIssueReadScope::None;
    };
    let rbac = RbacEngine::default();
    let held = RbacEngine::held_permissions_for(props, Some(tenant));
    // One who may not read the table reads no issue (`holdsModelPermission`).
    if rbac
        .check_table_permission(table, props, DatabaseRequestType::Read, &held)
        .is_err()
    {
        return DataSecurityIssueReadScope::None;
    }
    let reading: Vec<&UserPermission> = held
        .rows
        .iter()
        .filter(|row| DATA_SECURITY_ISSUE_READERS.contains(&row.permission.as_str()))
        .collect();
    // A grant reaching the whole project leaves no label to hold the reads to (`LabelGrant`).
    let is_project_wide = reading
        .iter()
        .any(|row| row.is_allow_row() && row.is_project_wide());
    let granted_label_ids = if is_project_wide {
        Vec::new()
    } else {
        label_uuids(
            reading
                .iter()
                .filter(|row| row.is_allow_row() && row.is_limited_to_labels())
                .flat_map(|row| &row.label_ids),
        )
    };
    let owned: Vec<&&UserPermission> = reading.iter().filter(|row| row.is_owned_scoped()).collect();
    let owned_team_ids = (!is_project_wide && !owned.is_empty())
        .then(|| label_uuids(owned.iter().filter_map(|row| row.team_id.as_ref())));
    let blocked_label_ids = label_uuids(
        reading
            .iter()
            .filter(|row| row.is_block_row() && row.has_labels())
            .flat_map(|row| &row.label_ids),
    );
    if granted_label_ids.is_empty() && blocked_label_ids.is_empty() && owned_team_ids.is_none() {
        return DataSecurityIssueReadScope::All;
    }
    DataSecurityIssueReadScope::Labelled(LabelledIssueScope {
        granted_label_ids,
        blocked_label_ids,
        owned_team_ids,
        user_id: props
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok()),
    })
}

/// SQL holding a `DataSecurityIssue` row aliased `issue` to what `scope` reads
/// (`writeReadableDataSecurityIssueSql`): not deleted; of a store with a granted label, or one the
/// reader or a team of their owned grants owns; and of no store with a blocked label.
fn readable_issue_sql(issue: &str, scope: &LabelledIssueScope, binder: &mut ParamBinder) -> String {
    let mut parts = vec![format!("{issue}.\"deletedAt\" IS NULL")];
    let store = format!("{issue}.\"dataStoreId\"");
    let project = format!("{issue}.\"projectId\"");
    if !scope.granted_label_ids.is_empty() || scope.owned_team_ids.is_some() {
        let mut grants: Vec<String> = Vec::new();
        if !scope.granted_label_ids.is_empty() {
            let labels = binder.push(SqlParam::UuidArray(scope.granted_label_ids.clone()));
            let alias = binder.next_alias("airdsgrant");
            grants.push(one_row_exists(&format!(
                "SELECT 1 FROM \"DataStoreLabel\" {alias} WHERE {alias}.\"dataStoreId\" = {store} AND {alias}.\"labelId\" = ANY({labels}::uuid[])"
            )));
        }
        if let Some(teams) = &scope.owned_team_ids {
            if let Some(user) = scope.user_id {
                let user = binder.push(SqlParam::Uuid(user));
                let alias = binder.next_alias("airdsownu");
                grants.push(one_row_exists(&format!(
                    "SELECT 1 FROM \"DataStoreOwnerUser\" {alias} WHERE {alias}.\"dataStoreId\" = {store} AND {alias}.\"projectId\" = {project} AND {alias}.\"userId\" = {user} AND {alias}.\"deletedAt\" IS NULL"
                )));
            }
            if !teams.is_empty() {
                let teams = binder.push(SqlParam::UuidArray(teams.clone()));
                let alias = binder.next_alias("airdsownt");
                grants.push(one_row_exists(&format!(
                    "SELECT 1 FROM \"DataStoreOwnerTeam\" {alias} WHERE {alias}.\"dataStoreId\" = {store} AND {alias}.\"projectId\" = {project} AND {alias}.\"teamId\" = ANY({teams}::uuid[]) AND {alias}.\"deletedAt\" IS NULL"
                )));
            }
        }
        parts.push(if grants.is_empty() {
            "FALSE".to_string()
        } else {
            format!("({})", grants.join(" OR "))
        });
    }
    if !scope.blocked_label_ids.is_empty() {
        let labels = binder.push(SqlParam::UuidArray(scope.blocked_label_ids.clone()));
        let alias = binder.next_alias("airdsblock");
        parts.push(one_row_not_exists(&format!(
            "SELECT 1 FROM \"DataStoreLabel\" {alias} WHERE {alias}.\"dataStoreId\" = {store} AND {alias}.\"labelId\" = ANY({labels}::uuid[])"
        )));
    }
    parts.join(" AND ")
}

/// What keeps a run about a Data Security issue from a reader who reads some issues and not every
/// one (`getDataSecurityKeyConditions`, scope `labelled`), on the run aliased `alias`: every issue
/// it is for must be one they read (`issue`, the scope their reads of an issue are held to) - the
/// issue it names, each issue in its task's context, and each issue that names it as its fix -
/// and a Data Security fix recipe must be the fix of one such issue.
fn readable_data_security_condition(
    alias: &str,
    issue: &LabelledIssueScope,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let types = binder.push(SqlParam::TextArray(
        DATA_SECURITY_FIX_TASK_TYPES
            .iter()
            .map(ToString::to_string)
            .collect(),
    ));
    let readable = |issue_alias: &str, binder: &mut ParamBinder| {
        Ok::<String, DbError>(readable_issue_sql(issue_alias, issue, binder))
    };
    let single = binder.next_alias("airdsissue");
    let readable_single = readable(&single, binder)?;
    let entries = binder.next_alias("airdsentry");
    let ids = binder.next_alias("airdsids");
    let context_issue = binder.next_alias("airdsctx");
    let readable_context = readable(&context_issue, binder)?;
    let unreadable = binder.next_alias("airdslinked");
    let readable_unlinked = readable(&unreadable, binder)?;
    let fixed = binder.next_alias("airdsfixed");
    let readable_fixed = readable(&fixed, binder)?;
    let named = format!("{alias}.\"triggeredByDataSecurityIssueId\"");
    let context = format!("{alias}.\"taskContext\"");
    let list = |path: &str| {
        format!(
            "CASE WHEN jsonb_typeof({context}->{path}) = 'array' THEN {context}->{path} ELSE \
             CAST('[]' AS jsonb) END"
        )
    };
    let stores = list("'infrastructureFix'->'stores'");
    let leaks = list("'telemetryLeakFix'->'leaks'");
    let leak_issues = list("'telemetryLeakFix'->'issues'");
    let as_id = id_in_text(&format!("{entries}.\"v\""));
    let single_clause = format!(
        "({named} IS NULL OR {})",
        one_row_exists(&format!(
            "SELECT 1 FROM \"DataSecurityIssue\" {single} WHERE {single}.\"_id\" = {named} AND \
             {readable_single}"
        ))
    );
    let context_exists = one_row_exists(&format!(
        "SELECT 1 FROM \"DataSecurityIssue\" {context_issue} WHERE {context_issue}.\"_id\" = \
         {ids}.\"id\" AND {readable_context}"
    ));
    let context_clause = format!(
        "({context} IS NULL OR {})",
        one_row_not_exists(&format!(
            "SELECT 1 FROM (SELECT {as_id} AS \"id\" FROM (SELECT \"elem\"->>'issueId' AS \"v\" \
             FROM jsonb_array_elements({stores}) AS \"elem\" UNION ALL SELECT \
             \"elem\"->>'issueId' AS \"v\" FROM jsonb_array_elements({leaks}) AS \"elem\" UNION \
             ALL SELECT \"elem\"->>'issueId' AS \"v\" FROM jsonb_array_elements({leak_issues}) AS \
             \"elem\") AS {entries}) AS {ids} WHERE NOT ({ids}.\"id\" IS NOT NULL AND \
             {context_exists})"
        ))
    );
    let linked_clause = one_row_not_exists(&format!(
        "SELECT 1 FROM \"DataSecurityIssue\" {unreadable} WHERE {unreadable}.\"codeFixTaskId\" = \
         {alias}.\"_id\" AND {unreadable}.\"deletedAt\" IS NULL AND NOT ({readable_unlinked})"
    ));
    let recipe_clause = format!(
        "({alias}.\"codeFixTaskType\" IS NULL OR {alias}.\"codeFixTaskType\" <> \
         ALL({types}::text[]) OR {})",
        one_row_exists(&format!(
            "SELECT 1 FROM \"DataSecurityIssue\" {fixed} WHERE {fixed}.\"codeFixTaskId\" = \
             {alias}.\"_id\" AND {readable_fixed}"
        ))
    );
    Ok(format!(
        "({single_clause} AND {context_clause} AND {linked_clause} AND {recipe_clause})"
    ))
}

/// What keeps every run about a Data Security issue from a reader who may not read every issue
/// (`getDataSecurityKeyConditions`, scope `none`): the run names no issue, fixes none, and no
/// issue names it as its fix.
fn no_data_security_condition(alias: &str, binder: &mut ParamBinder) -> String {
    let types = binder.push(SqlParam::TextArray(
        DATA_SECURITY_FIX_TASK_TYPES
            .iter()
            .map(ToString::to_string)
            .collect(),
    ));
    let issue = binder.next_alias("airissue");
    let no_linked = one_row_not_exists(&format!(
        "SELECT 1 FROM \"DataSecurityIssue\" {issue} WHERE {issue}.\"codeFixTaskId\" = \
         {alias}.\"_id\" AND {issue}.\"deletedAt\" IS NULL"
    ));
    format!(
        "({alias}.\"triggeredByDataSecurityIssueId\" IS NULL AND ({alias}.\"codeFixTaskType\" IS \
         NULL OR {alias}.\"codeFixTaskType\" <> ALL({types}::text[])) AND {no_linked})"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{UserPermission, UserTenantAccessPermission};

    const PROJECT: &str = "5b0b9b9e-3f1f-4a3d-9e0e-7f8b7a1c2d3e";
    const USER: &str = "b9a0f0c4-8a39-4bd6-9d39-2d8f41a7f1a1";

    fn member(permission: &str) -> InteractionProps {
        let mut props = InteractionProps {
            user_id: Some(USER.to_string()),
            tenant_id: Some(PROJECT.to_string()),
            ..InteractionProps::default()
        };
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow(permission)],
            },
        );
        props
    }

    #[test]
    fn a_reader_is_read_off_their_props() -> Result<(), uuid::Error> {
        let reader = AiRunReader::of(&member("ProjectMember"));
        assert_eq!(
            reader,
            AiRunReader {
                user_id: Some(Uuid::parse_str(USER)?),
                reads_every_run: false,
                sees_every_private_record: false,
                reads_every_data_security_issue: false,
                readable_data_security_issues: None,
                held_subjects: [SUBJECTS[0], SUBJECTS[1], SUBJECTS[3], SUBJECTS[4]]
                    .map(|(key, table)| HeldSubject {
                        key,
                        table,
                        reads: Some(Vec::new()),
                    })
                    .to_vec(),
            }
        );
        let admin = AiRunReader::of(&member("ProjectAdmin"));
        assert!(!admin.reads_every_run);
        assert!(admin.sees_every_private_record && admin.reads_every_data_security_issue);
        let root = AiRunReader::of(&InteractionProps::root());
        assert!(root.reads_every_run && root.sees_every_private_record);
        Ok(())
    }

    #[test]
    fn a_run_row_is_read_as_a_code_fix_or_the_readers_own() -> Result<(), DbError> {
        let mut binder = ParamBinder::new();
        let sql = AiRunCondition::Run(AiRunReader::of(&member("ProjectMember")))
            .compile("t0", &mut binder)?;
        assert!(
            sql.starts_with("((t0.\"runType\" = ANY($1::text[]) OR t0.\"userId\" = $2) AND ("),
            "{sql}"
        );
        assert!(
            sql.contains("SELECT t0.\"codeTaskId\" WHERE t0.\"codeTaskId\" IS NOT NULL"),
            "{sql}"
        );
        assert!(
            !sql.contains("EXISTS ("),
            "AI run privacy SQL must use one-row sub-selects instead of nested EXISTS: {sql}"
        );
        // A Project Admin sees every private record and Data Security issue, not others' chats.
        let mut binder = ParamBinder::new();
        let sql = AiRunCondition::Run(AiRunReader::of(&member("ProjectAdmin")))
            .compile("t0", &mut binder)?;
        assert_eq!(
            sql,
            "((t0.\"runType\" = ANY($1::text[]) OR t0.\"userId\" = $2))"
        );
        // OneUptime reads every run.
        let mut binder = ParamBinder::new();
        let root = AiRunReader::of(&InteractionProps::root());
        assert_eq!(
            AiRunCondition::Run(root.clone()).compile("t0", &mut binder)?,
            "TRUE"
        );
        assert_eq!(
            AiRunCondition::NamesReadableRun {
                column: "aiRunId".to_string(),
                reader: root.clone(),
            }
            .compile("t0", &mut binder)?,
            "TRUE"
        );
        assert_eq!(
            AiRunCondition::CarriesSeenRecords(root).compile("t0", &mut binder)?,
            "TRUE"
        );
        Ok(())
    }

    fn holding(permissions: Vec<UserPermission>) -> InteractionProps {
        let mut props = member("ProjectMember");
        if let Some(access) = props.user_tenant_access_permission.get_mut(PROJECT) {
            access.permissions = permissions;
        }
        props
    }

    /// What `props`' reads of each thing a run may be for are held to, by its table.
    fn held(props: &InteractionProps) -> Vec<(&'static str, Option<usize>)> {
        AiRunReader::of(props)
            .held_subjects
            .iter()
            .map(|subject| (subject.table, subject.reads.as_ref().map(Vec::len)))
            .collect()
    }

    /// A project in which nothing is set apart: whoever reads runs reads those for an insight or
    /// an exception there is, whichever role they read them by.
    #[test]
    fn a_run_for_an_insight_or_an_exception_there_is_is_read_by_every_role() {
        let there_is = vec![
            ("AIInsight", Some(0)),
            ("TelemetryException", Some(0)),
            ("TelemetryException", Some(0)),
            ("Monitor", Some(0)),
        ];
        for role in ["ProjectMember", "Viewer", "CodeViewer", "RunbookViewer"] {
            assert_eq!(held(&member(role)), there_is, "{role}");
        }
        for role in ["ProjectOwner", "ProjectAdmin"] {
            assert_eq!(held(&member(role)), vec![], "{role}");
        }
        assert_eq!(held(&InteractionProps::root()), vec![]);
    }

    /// Owners and labels hold for a run as for what it is for, and a role that is blocked from
    /// it, or reads it in no project, reads no run for one.
    #[test]
    fn a_run_is_held_to_the_owners_and_labels_of_what_it_is_for() -> Result<(), DbError> {
        let label = "11111111-1111-4111-8111-111111111111";
        let allow = UserPermission::allow;
        let block = UserPermission::block;
        let owned = |role| allow(role).with_scope(PermissionScope::Owned);
        let each = |reads: Option<usize>| -> Vec<(&'static str, Option<usize>)> {
            SUBJECTS.iter().map(|(_, table)| (*table, reads)).collect()
        };
        let each_by_one = each(Some(1));
        for role in ["ProjectMember", "Viewer", "CodeMember"] {
            for held_to in [allow(role).with_labels([label]), owned(role)] {
                assert_eq!(held(&holding(vec![held_to])), each_by_one, "{role}");
            }
        }
        // A role that reaches the whole project, beside one that does not.
        let both = holding(vec![owned("ProjectMember"), allow("TelemetryViewer")]);
        for (table, reads) in held(&both) {
            let every_one = table == "TelemetryException";
            assert_eq!(reads, Some(usize::from(!every_one)), "{table}");
        }
        let kept = holding(vec![allow("ProjectMember"), block("ProjectMember")]);
        let none = each(None);
        assert_eq!(held(&kept), none);
        let mut across = member("ProjectMember");
        across.is_multi_tenant_request = true;
        assert_eq!(held(&across), none);
        assert_eq!(held(&member("StatusPageViewer")), none);

        let mut binder = ParamBinder::new();
        let conditions = own_conditions("run", &AiRunReader::of(&kept), &mut binder)?;
        for named in [
            "run.\"triggeredByAiInsightId\" IS NULL",
            "run.\"triggeredByTelemetryExceptionId\" IS NULL",
        ] {
            assert!(conditions.iter().any(|sql| sql == named), "{conditions:?}");
        }
        let by_label = holding(vec![allow("ProjectMember").with_labels([label])]);
        let conditions = own_conditions("run", &AiRunReader::of(&by_label), &mut binder)?;
        for (table, labels) in [
            ("AIInsight", "HostLabel"),
            ("TelemetryException", "ServiceLabel"),
            ("Service", "ServiceLabel"),
        ] {
            let from = format!("FROM \"{table}\" airsubject");
            assert!(
                conditions
                    .iter()
                    .any(|sql| sql.contains(&from) && sql.contains(labels)),
                "{table}: {conditions:?}"
            );
        }
        Ok(())
    }

    /// What people add to a task's requests holds the whole task: found by its task, through the
    /// index whose text is the condition's own.
    #[test]
    fn a_task_is_held_to_what_was_added_to_its_requests() -> Result<(), DbError> {
        let index = include_str!("../migrations/1809358485000-FindTasksByWhatPeopleAddToThem.sql");
        assert!(index.contains(&format!("\"taskContext\" @? '{ADDED_ENTRIES}'")));
        assert!(index.contains(&format!("(COALESCE(\"{TASK_KEY}\", \"_id\"))")));

        let sql_for = |props: &InteractionProps| {
            added_condition("run", &AiRunReader::of(props), &mut ParamBinder::new())
        };
        assert_eq!(sql_for(&member("ProjectAdmin"))?, None);
        assert_eq!(sql_for(&InteractionProps::root())?, None);
        // Who reads every service reads what was added of one, there or gone.
        let every_one = sql_for(&member("ProjectMember"))?.unwrap_or_default();
        for part in [
            "COALESCE(run.\"codeTaskId\", run.\"_id\") AS \"task_id\"",
            &format!(".\"taskContext\" @? '{ADDED_ENTRIES}'"),
            "IN ('Exception')",
            "IN ('Monitor')",
            "FROM \"Monitor\" airsubject",
        ] {
            assert!(every_one.contains(part), "{part}: {every_one}");
        }
        assert!(!every_one.contains("'serviceId'"), "{every_one}");
        let label = "11111111-1111-4111-8111-111111111111";
        let labelled = UserPermission::allow("ProjectMember").with_labels([label]);
        let some = sql_for(&holding(vec![labelled]))?.unwrap_or_default();
        for part in ["IN ('Logs', 'Profile')", "->>'serviceId'", "MonitorLabel"] {
            assert!(some.contains(part), "{part}: {some}");
        }
        let blocked = holding(vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("ProjectMember"),
        ]);
        let none = sql_for(&blocked)?.unwrap_or_default();
        assert!(!none.contains("airsubject"), "{none}");
        Ok(())
    }

    #[test]
    fn work_on_a_pull_request_is_held_to_that_pull_request() -> Result<(), DbError> {
        let sql_for = |props: &InteractionProps| {
            run_about_sql("run", &AiRunReader::of(props), &mut ParamBinder::new())
        };
        assert_eq!(sql_for(&member("ProjectAdmin"))?, None);
        assert_eq!(sql_for(&InteractionProps::root())?, None);
        let sql = sql_for(&member("ProjectMember"))?.unwrap_or_default();
        for part in [
            "((run.\"codeTaskId\" IS NULL AND CASE WHEN COALESCE(run.\"taskContext\" #>> \
             '{github,pullRequestNumber}', run.\"taskContext\" #>> \
             '{codeHostPullRequest,pullRequestNumber}') ~ '^[0-9]{1,9}$' THEN",
            ".\"_id\" IN (run.\"_id\", run.\"codeTaskId\")",
            ".\"codeRepositoryId\" = ",
            ".\"carriedIncidentIds\" IS NULL",
            ".\"aiRunId\" IS NOT NULL",
            "SELECT run.\"codeTaskId\" WHERE run.\"codeTaskId\" IS NOT NULL",
        ] {
            assert!(sql.contains(part), "{part}: {sql}");
        }
        // `own_conditions` is emitted once across the run, its task, and its PR opener.
        assert_eq!(
            sql.matches("FROM \"AutoRemediationSuggestion\"").count(),
            1,
            "own_conditions must appear once, not 4x: {sql}"
        );
        assert!(
            !sql.contains("EXISTS ("),
            "must use one-row sub-selects instead of nested EXISTS: {sql}"
        );
        Ok(())
    }

    #[test]
    fn a_row_naming_a_run_is_read_through_it() -> Result<(), DbError> {
        let mut binder = ParamBinder::new();
        let sql = AiRunCondition::NamesReadableRun {
            column: "aiRunId".to_string(),
            reader: AiRunReader::of(&member("ProjectMember")),
        }
        .compile("t0", &mut binder)?;
        assert!(
            sql.starts_with(
                "(t0.\"aiRunId\" IS NULL OR ((SELECT 1 FROM \"AIRun\" airrun1 WHERE airrun1.\"_id\" = t0.\"aiRunId\" AND "
            ),
            "{sql}"
        );
        assert!(AiRunCondition::NamesReadableRun {
            column: "bad\"column".to_string(),
            reader: AiRunReader::of(&member("ProjectMember")),
        }
        .compile("t0", &mut ParamBinder::new())
        .is_err());
        let carried = AiRunCondition::CarriesSeenRecords(AiRunReader::of(&member("ProjectMember")))
            .compile("t0", &mut binder)?;
        assert!(
            carried.contains("t0.\"carriedIncidentIds\" IS NULL"),
            "{carried}"
        );
        assert!(
            carried.contains("t0.\"carriedAlertIds\" IS NULL"),
            "{carried}"
        );
        Ok(())
    }

    #[test]
    fn data_security_issue_read_scope_covers_all_none_and_labelled_paths() -> Result<(), DbError> {
        let label_a = "11111111-1111-4111-8111-111111111111";
        let label_b = "22222222-2222-4222-8222-222222222222";
        let team_a = "33333333-3333-4333-8333-333333333333";

        // Master admin and root see every issue.
        let master = InteractionProps {
            is_master_admin: true,
            ..InteractionProps::default()
        };
        assert!(reads_every_data_security_issue(&master));
        assert_eq!(
            data_security_issue_read_scope(&master),
            DataSecurityIssueReadScope::All
        );

        // Multi-tenant or missing tenant sees none.
        let mut multi = member("SecurityAdmin");
        multi.is_multi_tenant_request = true;
        assert!(!reads_every_data_security_issue(&multi));
        assert_eq!(
            data_security_issue_read_scope(&multi),
            DataSecurityIssueReadScope::None
        );

        let no_access = InteractionProps {
            user_id: Some(USER.to_string()),
            tenant_id: Some(PROJECT.to_string()),
            ..InteractionProps::default()
        };
        assert!(!reads_every_data_security_issue(&no_access));
        assert_eq!(
            data_security_issue_read_scope(&no_access),
            DataSecurityIssueReadScope::None
        );

        // Table-wide block refuses every issue.
        let mut blocked_all = member("ReadDataSecurityIssue");
        if let Some(t) = blocked_all.user_tenant_access_permission.get_mut(PROJECT) {
            t.permissions
                .push(UserPermission::block("ReadDataSecurityIssue"));
        }
        assert!(!reads_every_data_security_issue(&blocked_all));
        assert_eq!(
            data_security_issue_read_scope(&blocked_all),
            DataSecurityIssueReadScope::None
        );

        // Labelled allow + owned allow + labelled block produces Labelled scope and SQL.
        let mut labelled_props = InteractionProps {
            user_id: Some(USER.to_string()),
            tenant_id: Some(PROJECT.to_string()),
            ..InteractionProps::default()
        };
        let label_allow = UserPermission {
            scope: Some(PermissionScope::Labels),
            ..UserPermission::allow("ReadDataSecurityIssue").with_labels([label_a, "not-a-uuid"])
        };
        let owned_allow = UserPermission {
            scope: Some(PermissionScope::Owned),
            team_id: Some(team_a.to_string()),
            ..UserPermission::allow("ReadDataSecurityIssue")
        };
        let label_block = UserPermission {
            scope: Some(PermissionScope::Labels),
            ..UserPermission::block("ReadDataSecurityIssue").with_labels([label_b])
        };
        labelled_props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![label_allow, owned_allow, label_block],
            },
        );
        assert!(!reads_every_data_security_issue(&labelled_props));
        let scope = data_security_issue_read_scope(&labelled_props);
        assert!(matches!(scope, DataSecurityIssueReadScope::Labelled(_)));

        let reader = AiRunReader::of(&labelled_props);
        assert!(!reader.reads_every_data_security_issue);
        assert!(reader.readable_data_security_issues.is_some());

        let mut binder = ParamBinder::new();
        let sql = AiRunCondition::Run(reader.clone()).compile("t0", &mut binder)?;
        assert!(sql.contains("DataStoreLabel"), "{sql}");
        assert!(sql.contains("DataStoreOwnerUser"), "{sql}");
        assert!(sql.contains("DataStoreOwnerTeam"), "{sql}");
        assert!(sql.contains("LIMIT 1) IS NULL"), "{sql}");
        assert!(sql.contains("telemetryLeakFix"), "{sql}");

        // Owned-scoped allow with no user_id and no team_id compiles to FALSE for grants.
        let mut anon_owned = InteractionProps {
            user_id: None,
            tenant_id: Some(PROJECT.to_string()),
            ..InteractionProps::default()
        };
        anon_owned.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission {
                    scope: Some(PermissionScope::Owned),
                    ..UserPermission::allow("ReadDataSecurityIssue")
                }],
            },
        );
        let anon_reader = AiRunReader::of(&anon_owned);
        let mut binder = ParamBinder::new();
        let anon_sql = AiRunCondition::NamesReadableRun {
            column: "aiRunId".to_string(),
            reader: anon_reader,
        }
        .compile("t0", &mut binder)?;
        assert!(anon_sql.contains("FALSE"), "{anon_sql}");

        // Project-wide allow plus label block keeps granted_label_ids empty while blocking label_b.
        let mut wide_with_block = member("ReadDataSecurityIssue");
        if let Some(t) = wide_with_block
            .user_tenant_access_permission
            .get_mut(PROJECT)
        {
            t.permissions.push(UserPermission {
                scope: Some(PermissionScope::Labels),
                ..UserPermission::block("ReadDataSecurityIssue").with_labels([label_b])
            });
        }
        let wide_scope = data_security_issue_read_scope(&wide_with_block);
        assert!(matches!(
            wide_scope,
            DataSecurityIssueReadScope::Labelled(ref s)
                if s.granted_label_ids.is_empty() && s.blocked_label_ids.len() == 1
        ));

        // API key (no user_id) reading runs gets project-wide clause without userId check.
        let mut api_reader = AiRunReader::of(&member("ProjectAdmin"));
        api_reader.user_id = None;
        let mut binder = ParamBinder::new();
        let api_sql = readable_run_row_sql("t0", &api_reader, &mut binder)?;
        assert_eq!(
            api_sql.as_deref(),
            Some("((t0.\"runType\" = ANY($1::text[])))")
        );
        assert_eq!(
            readable_named(INCIDENT, "t0", "incidentId", &api_reader, &mut binder)?,
            "TRUE"
        );
        Ok(())
    }
}
