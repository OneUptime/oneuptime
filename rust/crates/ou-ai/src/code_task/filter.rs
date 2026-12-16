//! Which code-fix runs a reader may read (Node's `AIRunOutputReadFilter`, the part Code reads
//! runs through: `getRunAboutSql` and `applyToRunRow`).
//!
//! A code-fix run is the project's, but what it is about may not be the reader's: a private
//! incident or alert it was started from or carries, a part of one (an auto-remediation
//! suggestion), or a Data Security issue. A reply is read as the task it answers is. The
//! conditions are written on the run row aliased `alias`, their values bound through the
//! statement's [`ParamBinder`].
//!
//! Data Security issues are read here as Node reads them for a reader who may read every
//! issue, or none: a reader whose Data Security permission is held to labels or to owned
//! records reads no run about an issue, which keeps from them the runs Node also keeps.

use ou_db_pg::record_privacy::{
    private_record_columns, should_bypass_record_privacy, PrivateRecordKind, ALERT, INCIDENT,
};
use ou_db_pg::{DbError, InteractionProps, ParamBinder, SqlParam};
use uuid::Uuid;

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

/// The records a run carries beside the one it was started from (`AI_RUN_CARRIED_KEYS`).
const CARRIED_KEYS: [(&str, PrivateRecordKind); 2] =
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

/// `getRunAboutSql`: what the run aliased `alias` must meet for `props` to read it - None when
/// nothing keeps a run from them.
pub(crate) fn run_about_sql(
    alias: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    let mut conditions = own_conditions(alias, props, binder)?;
    if let Some(task) = task_condition(alias, props, binder)? {
        conditions.push(task);
    }
    Ok((!conditions.is_empty()).then(|| format!("({})", conditions.join(" AND "))))
}

/// The kinds of run OneUptime starts by itself, which every member reads
/// (`RUNS_ONEUPTIME_STARTS`).
const RUNS_ONEUPTIME_STARTS: [&str; 4] = [
    "Investigation",
    "RemediationPlan",
    "RemediationExecution",
    "SecurityCaseResponse",
];

/// `getReadableRunsSql`: what a row naming a run in `key` must meet for `props` to read it -
/// it names none, or one they may read. None when nothing keeps a run from them.
pub(crate) fn readable_runs_sql(
    key: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(None);
    }
    let run = binder.next_alias("airrun");
    let project_wide = binder.push(SqlParam::TextArray(vec!["CodeFix".to_string()]));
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
    if let Some(user) = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        let asker = binder.push(SqlParam::Uuid(user));
        read_by.push(format!("{run}.\"userId\" = {asker}"));
    }
    let mut conditions = vec![format!("({})", read_by.join(" OR "))];
    conditions.extend(own_conditions(&run, props, binder)?);
    if let Some(task) = task_condition(&run, props, binder)? {
        conditions.push(task);
    }
    Ok(Some(format!(
        "({key} IS NULL OR EXISTS (SELECT 1 FROM \"AIRun\" {run} WHERE {run}.\"_id\" = {key} AND \
         {}))",
        conditions.join(" AND ")
    )))
}

/// `getCarriedRecordsSql`: the records the row aliased `alias` carries are each one `props`
/// may read. None for a reader who sees every private record.
pub(crate) fn carried_records_sql(
    alias: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    if should_bypass_record_privacy(props) {
        return Ok(None);
    }
    let mut conditions = Vec::new();
    for (column, kind) in CARRIED_KEYS {
        conditions.push(carried_condition(alias, column, kind, props, binder)?);
    }
    Ok(Some(format!("({})", conditions.join(" AND "))))
}

/// The conditions on the columns of the run itself (`writeOwnConditions`).
fn own_conditions(
    alias: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Vec<String>, DbError> {
    let mut conditions = Vec::new();
    if !should_bypass_record_privacy(props) {
        for (column, kind) in RECORD_KEYS {
            conditions.push(record_condition(alias, column, kind, props, binder)?);
        }
        for (column, part_table) in PART_KEYS {
            conditions.push(part_condition(alias, column, part_table, props, binder)?);
        }
        for (column, kind) in CARRIED_KEYS {
            conditions.push(carried_condition(alias, column, kind, props, binder)?);
        }
    }
    if !reads_every_data_security_issue(props) {
        conditions.push(no_data_security_condition(alias, binder));
    }
    Ok(conditions)
}

/// A reply is read as the task it answers (`getTaskKeyCondition`).
fn task_condition(
    alias: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    let task = binder.next_alias("airtask");
    let conditions = own_conditions(&task, props, binder)?;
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

/// A record the run names in `column` (`getRecordKeyCondition`): none, or one there is that
/// `props` may read.
fn record_condition(
    alias: &str,
    column: &str,
    kind: PrivateRecordKind,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let named = format!("{alias}.\"{column}\"");
    let record = binder.next_alias("airrec");
    let readable = readable_named(kind, alias, column, props, binder)?;
    Ok(format!(
        "({named} IS NULL OR (EXISTS (SELECT 1 FROM \"{}\" {record} WHERE {record}.\"_id\" = \
         {named}) AND {readable}))",
        kind.table
    ))
}

/// A part of a record the run names in `column` (`getPartKeyCondition`): none, or one whose
/// records `props` may each read.
fn part_condition(
    alias: &str,
    column: &str,
    part_table: &str,
    props: &InteractionProps,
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
            props,
            binder,
        )?;
        seen.push_str(&format!(" AND {readable}"));
    }
    Ok(format!(
        "({named} IS NULL OR EXISTS (SELECT 1 FROM \"{part_table}\" {part} WHERE {part}.\"_id\" \
         = {named}{seen}))"
    ))
}

/// The records the run carries in the list `column` (`getCarriedKeyCondition`): every id in
/// it is one of a record there is that `props` may read.
fn carried_condition(
    alias: &str,
    column: &str,
    kind: PrivateRecordKind,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let list = format!("{alias}.\"{column}\"");
    let entry = binder.next_alias("airentry");
    let ids = binder.next_alias("airids");
    let record = binder.next_alias("aircarried");
    let readable = readable_named(kind, &ids, "id", props, binder)?;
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

/// `PrivateRecordReadFilter.getOptionalRecordReadRaw` on `column` of the row aliased `alias`:
/// it names no record of `kind` that is private and unseen by `props`.
fn readable_named(
    kind: PrivateRecordKind,
    alias: &str,
    column: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    match kind.names_filter(column, props) {
        Some(condition) => condition.compile(alias, binder),
        None => Ok("TRUE".to_string()),
    }
}

/// Whether `props` reads every Data Security issue of the project (`getDataSecurityIssueReadScope`
/// is `all`): OneUptime itself and a server admin, and a member holding a Data Security read
/// permission on every issue - not held to labels or to the records they own.
pub(crate) fn reads_every_data_security_issue(props: &InteractionProps) -> bool {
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
        .any(|row| row.has_labels() || row.scope == Some(ou_db_pg::PermissionScope::Owned));
    is_held && !is_blocked && !is_narrowed
}

/// What keeps every run about a Data Security issue from a reader who may not read every
/// issue (`getDataSecurityKeyConditions`, scope `none`): the run names no issue, fixes none,
/// and no issue names it as its fix.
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
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};

    fn member(project: &str, permissions: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps {
            user_id: Some("b9a0f0c4-8a39-4bd6-9d39-2d8f41a7f1a1".to_string()),
            tenant_id: Some(project.to_string()),
            ..InteractionProps::default()
        };
        props.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions,
            },
        );
        props
    }

    const PROJECT: &str = "5b0b9b9e-3f1f-4a3d-9e0e-7f8b7a1c2d3e";

    #[test]
    fn root_reads_every_run() -> Result<(), DbError> {
        let mut binder = ParamBinder::new();
        let sql = run_about_sql("\"AIRun\"", &InteractionProps::root(), &mut binder)?;
        assert_eq!(sql, None);
        Ok(())
    }

    #[test]
    fn a_member_reads_runs_held_to_private_records_and_data_security() -> Result<(), DbError> {
        let props = member(PROJECT, vec![UserPermission::allow("ProjectMember")]);
        let mut binder = ParamBinder::new();
        let sql = run_about_sql("\"AIRun\"", &props, &mut binder)?.unwrap_or_default();
        for needle in [
            "\"AIRun\".\"triggeredByIncidentId\" IS NULL",
            "\"AIRun\".\"triggeredByAlertId\" IS NULL",
            "\"AutoRemediationSuggestion\"",
            "\"AIRun\".\"carriedIncidentIds\" IS NULL",
            "\"AIRun\".\"triggeredByDataSecurityIssueId\" IS NULL",
            "\"AIRun\".\"codeTaskId\" IS NULL OR EXISTS",
        ] {
            assert!(sql.contains(needle), "{needle} missing from {sql}");
        }
        Ok(())
    }

    #[test]
    fn a_project_admin_reads_private_records_and_every_data_security_issue() -> Result<(), DbError>
    {
        let props = member(PROJECT, vec![UserPermission::allow("ProjectAdmin")]);
        assert!(reads_every_data_security_issue(&props));
        let mut binder = ParamBinder::new();
        assert_eq!(run_about_sql("\"AIRun\"", &props, &mut binder)?, None);
        Ok(())
    }

    #[test]
    fn a_data_security_permission_held_to_labels_reads_no_issue() {
        let mut row = UserPermission::allow("SecurityViewer");
        row.label_ids = vec!["4c1f9d1e-1a2b-4c3d-8e9f-0a1b2c3d4e5f".to_string()];
        let props = member(PROJECT, vec![UserPermission::allow("ProjectMember"), row]);
        assert!(!reads_every_data_security_issue(&props));
        let props = member(PROJECT, vec![UserPermission::allow("SecurityViewer")]);
        assert!(reads_every_data_security_issue(&props));
    }
}
