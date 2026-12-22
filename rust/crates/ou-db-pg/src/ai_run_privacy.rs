//! What of OneUptime AI's runs, and of what they made, a reader may read - Node's
//! `AIRunPrivacyFilter` and `AIRunOutputReadFilter` (#9155, #9165, #9186, #10456).
//!
//! AI runs mix two kinds of row. A chat is personal: only the person who asked reads it, not
//! even Project Owners and Project Admins. A code fix is the project's. A run OneUptime starts by
//! itself - an investigation, the runs that work out and apply a fix, a security case's - is read
//! where its record is. Whatever its kind, a run about a private incident or alert - by the keys
//! it names it by, a fix proposed for one, or the task it is a turn of - is read only by those
//! who see that record, and one carrying a record that is gone only by those who see every
//! private record. A Data Security fix task is read only by those who read Data Security issues.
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

use crate::metadata::find_table;
use crate::props::{
    DatabaseRequestType, DbError, InteractionProps, PermissionScope, UserPermission,
};
use crate::query::{ParamBinder, SqlParam};
use crate::rbac::RbacEngine;
use crate::record_privacy::{
    private_record_columns, should_bypass_record_privacy, PrivateRecordCondition,
    PrivateRecordKind, RecordReach, ALERT, INCIDENT,
};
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
        }
    }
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
    let mut conditions = own_conditions(alias, reader, binder)?;
    if let Some(task) = task_condition(alias, reader, binder)? {
        conditions.push(task);
    }
    Ok((!conditions.is_empty()).then(|| format!("({})", conditions.join(" AND "))))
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
        format!(
            "({run}.\"userId\" IS NULL AND {run}.\"runType\" = ANY({started_by_oneuptime}::text[]))"
        ),
    ];
    if let Some(user) = reader.user_id {
        let asker = binder.push(SqlParam::Uuid(user));
        read_by.push(format!("{run}.\"userId\" = {asker}"));
    }
    let mut conditions = vec![format!("({})", read_by.join(" OR "))];
    conditions.extend(own_conditions(&run, reader, binder)?);
    if let Some(task) = task_condition(&run, reader, binder)? {
        conditions.push(task);
    }
    Ok(Some(format!(
        "({key} IS NULL OR EXISTS (SELECT 1 FROM \"AIRun\" {run} WHERE {run}.\"_id\" = {key} AND \
         {}))",
        conditions.join(" AND ")
    )))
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
    Ok(conditions)
}

/// A reply is read as the task it answers (`getTaskKeyCondition`).
fn task_condition(
    alias: &str,
    reader: &AiRunReader,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    let task = binder.next_alias("airtask");
    let conditions = own_conditions(&task, reader, binder)?;
    if conditions.is_empty() {
        return Ok(None);
    }
    let column = format!("{alias}.\"{TASK_KEY}\"");
    Ok(Some(format!(
        "({column} IS NULL OR EXISTS (SELECT 1 FROM \"AIRun\" {task} WHERE {task}.\"_id\" = \
         {column} AND {}))",
        conditions.join(" AND ")
    )))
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
    Ok(format!(
        "({named} IS NULL OR (EXISTS (SELECT 1 FROM \"{}\" {record} WHERE {record}.\"_id\" = \
         {named}) AND {readable}))",
        kind.table
    ))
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
    Ok(format!(
        "({named} IS NULL OR EXISTS (SELECT 1 FROM \"{part_table}\" {part} WHERE {part}.\"_id\" \
         = {named}{seen}))"
    ))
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
    let as_id = format!(
        "CASE WHEN char_length({entry}.\"value\") = 36 AND {entry}.\"value\" ~* \
         '{CARRIED_ID_PATTERN}' THEN CAST({entry}.\"value\" AS uuid) END"
    );
    Ok(format!(
        "({list} IS NULL OR NOT EXISTS (SELECT 1 FROM (SELECT {as_id} AS \"id\" FROM \
         jsonb_array_elements_text({elements}) AS {entry}(\"value\")) AS {ids} WHERE NOT \
         ({ids}.\"id\" IS NOT NULL AND EXISTS (SELECT 1 FROM \"{}\" {record} WHERE \
         {record}.\"_id\" = {ids}.\"id\") AND {readable})))",
        kind.table
    ))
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
    PrivateRecordCondition::Readable {
        kind,
        reach: RecordReach::Names {
            column: column.to_string(),
        },
        user_id: reader.user_id,
    }
    .compile(alias, binder)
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
    if !scope.granted_label_ids.is_empty() || scope.owned_team_ids.is_some() {
        let mut grants: Vec<String> = Vec::new();
        if !scope.granted_label_ids.is_empty() {
            let labels = binder.push(SqlParam::UuidArray(scope.granted_label_ids.clone()));
            let alias = binder.next_alias("airdsgrant");
            grants.push(format!(
                "EXISTS (SELECT 1 FROM \"DataStoreLabel\" {alias} WHERE {alias}.\"dataStoreId\" = {store} AND {alias}.\"labelId\" = ANY({labels}::uuid[]))"
            ));
        }
        if let Some(teams) = &scope.owned_team_ids {
            if let Some(user) = scope.user_id {
                let user = binder.push(SqlParam::Uuid(user));
                let alias = binder.next_alias("airdsownu");
                grants.push(format!(
                    "EXISTS (SELECT 1 FROM \"DataStoreOwnerUser\" {alias} WHERE {alias}.\"dataStoreId\" = {store} AND {alias}.\"userId\" = {user} AND {alias}.\"deletedAt\" IS NULL)"
                ));
            }
            if !teams.is_empty() {
                let teams = binder.push(SqlParam::UuidArray(teams.clone()));
                let alias = binder.next_alias("airdsownt");
                grants.push(format!(
                    "EXISTS (SELECT 1 FROM \"DataStoreOwnerTeam\" {alias} WHERE {alias}.\"dataStoreId\" = {store} AND {alias}.\"teamId\" = ANY({teams}::uuid[]) AND {alias}.\"deletedAt\" IS NULL)"
                ));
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
        parts.push(format!(
            "NOT EXISTS (SELECT 1 FROM \"DataStoreLabel\" {alias} WHERE {alias}.\"dataStoreId\" = {store} AND {alias}.\"labelId\" = ANY({labels}::uuid[]))"
        ));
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
    let as_id = format!(
        "CASE WHEN char_length({entries}.\"v\") = 36 AND {entries}.\"v\" ~* \
         '{CARRIED_ID_PATTERN}' THEN CAST({entries}.\"v\" AS uuid) END"
    );
    let single_clause = format!(
        "({named} IS NULL OR EXISTS (SELECT 1 FROM \"DataSecurityIssue\" {single} WHERE \
         {single}.\"_id\" = {named} AND {readable_single}))"
    );
    let context_clause = format!(
        "({context} IS NULL OR NOT EXISTS (SELECT 1 FROM (SELECT {as_id} AS \"id\" FROM (SELECT \
         \"elem\"->>'issueId' AS \"v\" FROM jsonb_array_elements({stores}) AS \"elem\" UNION ALL \
         SELECT \"elem\"->>'issueId' AS \"v\" FROM jsonb_array_elements({leaks}) AS \"elem\" UNION \
         ALL SELECT \"elem\"->>'issueId' AS \"v\" FROM jsonb_array_elements({leak_issues}) AS \
         \"elem\") AS {entries}) AS {ids} WHERE NOT ({ids}.\"id\" IS NOT NULL AND EXISTS (SELECT 1 \
         FROM \"DataSecurityIssue\" {context_issue} WHERE {context_issue}.\"_id\" = {ids}.\"id\" \
         AND {readable_context}))))"
    );
    let linked_clause = format!(
        "NOT EXISTS (SELECT 1 FROM \"DataSecurityIssue\" {unreadable} WHERE \
         {unreadable}.\"codeFixTaskId\" = {alias}.\"_id\" AND {unreadable}.\"deletedAt\" IS NULL \
         AND NOT ({readable_unlinked}))"
    );
    let recipe_clause = format!(
        "({alias}.\"codeFixTaskType\" IS NULL OR {alias}.\"codeFixTaskType\" <> \
         ALL({types}::text[]) OR EXISTS (SELECT 1 FROM \"DataSecurityIssue\" {fixed} WHERE \
         {fixed}.\"codeFixTaskId\" = {alias}.\"_id\" AND {readable_fixed}))"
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
    format!(
        "({alias}.\"triggeredByDataSecurityIssueId\" IS NULL AND ({alias}.\"codeFixTaskType\" IS \
         NULL OR {alias}.\"codeFixTaskType\" <> ALL({types}::text[])) AND NOT EXISTS (SELECT 1 \
         FROM \"DataSecurityIssue\" {issue} WHERE {issue}.\"codeFixTaskId\" = {alias}.\"_id\" AND \
         {issue}.\"deletedAt\" IS NULL))"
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
        assert!(sql.contains("t0.\"codeTaskId\" IS NULL OR EXISTS"), "{sql}");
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
                "(t0.\"aiRunId\" IS NULL OR EXISTS (SELECT 1 FROM \"AIRun\" airrun1 WHERE airrun1.\"_id\" = t0.\"aiRunId\" AND "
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
        assert!(sql.contains("NOT EXISTS"), "{sql}");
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
