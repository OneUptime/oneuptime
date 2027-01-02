//! What the RBAC engine adds to a query (`ScopePredicate`), as SQL: which records a caller
//! reaches by their labels, their owners and the records they belong to.

use super::where_clause::as_a_check;
use super::*;
use crate::kept_statements::MOST_READS_KEPT;
use crate::labelled_references::LabelJoin;
use crate::props::DbError;
use crate::rows_kept::RowsKept;
use uuid::Uuid;

/// Additional parameterized SQL fragment injected by RBAC (e.g. label/owned/parent scope).
#[derive(Debug, Clone, PartialEq)]
pub enum ScopePredicate {
    /// Always false (empty grant set).
    False,
    /// `NOT EXISTS` labelled block on a table with a `labels` join table.
    NotHasAnyLabel {
        /// Join table name (e.g. `"IncidentLabel"`).
        join_table: String,
        /// Source FK column (e.g. `"incidentId"`).
        source_fk: String,
        /// Target FK column (`"labelId"`).
        target_fk: String,
        /// Blocked label UUIDs.
        label_ids: Vec<Uuid>,
    },
    /// `EXISTS` label grant on a table with a `labels` join table.
    HasAnyLabel {
        /// Join table name.
        join_table: String,
        /// Source FK column.
        source_fk: String,
        /// Target FK column.
        target_fk: String,
        /// Allowed label UUIDs.
        label_ids: Vec<Uuid>,
    },
    /// `EXISTS` owner grant on user/team owner tables (using strictly grant-row `team_ids`).
    OwnedByGrant {
        /// User owner table name.
        owner_user_table: String,
        /// Team owner table name.
        owner_team_table: String,
        /// Resource FK column in owner tables.
        fk_column: String,
        /// Caller's user UUID, if any.
        user_id: Option<Uuid>,
        /// Strictly the team UUIDs from the granting `Owned` permission rows.
        grant_team_ids: Vec<Uuid>,
    },
    /// The rows naming a record the caller or one of the grant's teams owns, by the key a model
    /// that takes its owners from another names it by (Node's `QueryHelper.inOwnedRecords` on
    /// that key: `@OwnedThrough`, or an owner table's resource): a record of one of `kinds`
    /// owned by `user_id` or one of `grant_team_ids`, by owner rows of `project_id` alone when
    /// it is given; or one of `also_ids`; or, with `or_null`, no record at all.
    InOwnedRecords {
        /// The narrowed row's column naming the record (`"monitorId"`).
        column: String,
        /// The owner tables of each kind the column may name a record of.
        kinds: Vec<OwnerTables>,
        /// Caller's user UUID, if any.
        user_id: Option<Uuid>,
        /// Strictly the team UUIDs from the granting `Owned` permission rows.
        grant_team_ids: Vec<Uuid>,
        /// The request's project, the only one whose owner rows count.
        project_id: Option<Uuid>,
        /// Records the column may name besides those owned (the project itself).
        also_ids: Vec<Uuid>,
        /// Whether a row naming no record is reached.
        or_null: bool,
    },
    /// `@CanAccessIfCanReadOn` naming a list of parents (an announcement's status pages): a row
    /// on one of the parents its join table lists that meets `parent_predicates` - or, unless
    /// `on_one`, on none that does.
    ParentListReadable {
        /// The join table listing each row's parents.
        join_table: String,
        /// Its column naming the row.
        child_fk: String,
        /// Its column naming the parent.
        parent_fk: String,
        /// The parents' table.
        parent_table: String,
        /// What a parent meets, against the parent table's alias.
        parent_predicates: Vec<ScopePredicate>,
        /// Whether the row is on one parent that meets them (or on none that does).
        on_one: bool,
        /// Whether a deleted parent counts as none: nobody reads one, so a read of the parents
        /// reaches no row through it - while the label rule weighs a row by the labels of every
        /// parent its join table lists, as Node's does.
        is_live: bool,
    },
    /// `@CanAccessIfCanReadOn` parent inheritance subquery.
    ParentReadable {
        /// FK column on child table.
        child_fk_column: String,
        /// Target parent table name.
        parent_table: String,
        /// Nested scope predicates evaluated against the parent table alias.
        parent_predicates: Vec<ScopePredicate>,
    },
    /// A rule about the private incidents, alerts and episodes the rows are or name: who reads
    /// them and what a write reaches (`record_privacy`).
    PrivateRecord(crate::record_privacy::PrivateRecordCondition),
    /// A rule about OneUptime AI's runs the rows are, or name, or carry records for: who reads
    /// them (`ai_run_privacy`).
    AiRun(crate::ai_run_privacy::AiRunCondition),
    /// What every reader of a subject may read of the rows (`read_audience`): a run of
    /// OneUptime's own whose writing all of them read reads only those.
    ReadAudience(crate::read_audience::AudienceCondition),
    /// Whose the open incidents, alerts or episodes the rows are, for one person
    /// (`whose_record`).
    Whose(crate::whose_record::WhoseRecord),
    /// Excludes `User` rows whose accounts only have pending (unaccepted) invitations in the
    /// reader's projects (`PendingInviteeProfiles.getNotPendingCondition`).
    NotPendingInvitee(crate::pending_invitee_profiles::ProfileReader),
    /// All listed columns on the current table are `NULL` (Node's
    /// `ReadPermission.getGrantedLabelsCondition` unlinked-row branch).
    AllColumnsNull(Vec<String>),
    /// The rows whose `column` is one of `values`: the insights about a kind of resource that has
    /// no owners. A row where it is empty is none of them.
    ColumnIn {
        /// The column (`"resourceType"`).
        column: String,
        /// The values.
        values: Vec<String>,
    },
    /// The rows whose `column` holds `id`: a project's own records. A row where it is empty, a
    /// record the installation shares with every project, is none of them.
    ColumnIs {
        /// The column (`"projectId"`).
        column: String,
        /// The ID.
        id: Uuid,
    },
    /// The rows whose `column` is above another column of the same row times a factor (Node's
    /// `QueryHelper.greaterThanOtherColumnTimes`): a host's load above twice its cores. A row
    /// where either is empty is none of them.
    AboveOtherColumnTimes {
        /// The column compared (`"latestLoadAverage15m"`).
        column: String,
        /// The column it is compared with (`"cpuCores"`).
        other: String,
        /// The factor.
        times: f64,
    },
    /// The rows whose `column` names no record carrying one of `label_ids`, and the rows whose
    /// `column` is empty (Node's `QueryHelper.linkedToNoneInAnyManyToMany`): a block with labels
    /// on a model without labels of its own leaves out the rows naming a record that carries one
    /// of them, its parent among them.
    KeyLinkedToNoLabel {
        /// The row's column naming the record (`"incidentId"`).
        column: String,
        /// Where each kind of record the column may name holds its labels.
        kinds: Vec<LabelJoin>,
        /// The labels the block takes away.
        label_ids: Vec<Uuid>,
    },
    /// The rows whose `column` names a record carrying one of `label_ids` (Node's
    /// `QueryHelper.oneLinkedToAny`, of one key): what a grant limited to labels reaches, on a
    /// model without labels of its own, through a record its rows name.
    KeyLinkedToAnyLabel {
        /// The row's column naming the record (`"monitorId"`).
        column: String,
        /// Where each kind of record the column may name holds its labels.
        kinds: Vec<LabelJoin>,
        /// The labels the grant is limited to.
        label_ids: Vec<Uuid>,
    },
    /// The rows `join_table` links to nothing: a metric type no service reports.
    LinkedToNothing {
        /// The join table (`"MetricTypeService"`).
        join_table: String,
        /// Its column naming the row (`"metricTypeId"`).
        source_fk: String,
    },
    /// The rows no record of `table` in their own project names in `column`: a connection to a
    /// Git server that no repository uses.
    NamedByNone {
        /// The records' table (`"CodeRepository"`).
        table: String,
        /// Its column naming the row (`"codeRepositoryConnectionId"`).
        column: String,
    },
    /// Every row, when the project has a record of `table` that meets `predicates`, whichever row
    /// it is; none, when it has not. Asked once of the project, not of each row.
    ProjectHasRecord {
        /// The records' table (`"Host"`).
        table: String,
        /// The project.
        project_id: Uuid,
        /// What the record meets, against its table's alias.
        predicates: Vec<ScopePredicate>,
    },
    /// The rows a person made, and those whose JSON says `true` that they are shared: the saved
    /// views they see.
    MadeByOrShared {
        /// The person.
        person: Uuid,
        /// The JSON column (`"facets"`).
        said_in: String,
        /// What it says `true` of (`"_isSharedWithProject"`).
        shared: String,
    },
    /// The rows of a state timeline a delete by query leaves (`rows_kept`), or those it may take.
    KeptOnDelete {
        /// What it leaves.
        kept: &'static RowsKept,
        /// Whether the rows are those that stay.
        stays: bool,
    },
    /// Logical OR of two or more predicates (e.g. Label Grant OR Owned Grant).
    Or(Vec<ScopePredicate>),
    /// Logical AND of predicates.
    And(Vec<ScopePredicate>),
}

/// The owner tables of a kind with owners of its own (`OwnerTableRegistry`), as a condition reads
/// who owns its records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerTables {
    /// The table of its owners who are people (`"MonitorOwnerUser"`).
    pub user_table: String,
    /// The table of its owners that are teams (`"MonitorOwnerTeam"`).
    pub team_table: String,
    /// The column of both naming the record they own (`"monitorId"`).
    pub fk_column: String,
}

/// How existence predicates are rendered into SQL.
///
/// Top-level filters keep `EXISTS (...)` / `NOT EXISTS (...)`, while predicates nested inside
/// `OR` branches of AI run privacy filters render as one-row scalar sub-selects
/// `((SELECT 1 ... LIMIT 1) IS [NOT] NULL)` so PostgreSQL plans each subquery once instead of
/// multiplying planner work across every `OR` nesting level.
///
/// What a `CASE` waits for is asked of one row after the other. PostgreSQL would read a set of
/// records that is too large for its memory again for each of them, so there they are looked up
/// one by one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExistsStyle {
    Exists,
    OfEachRow,
    OneRowSubquery,
}

fn format_exists(negated: bool, select_body: &str, style: ExistsStyle) -> String {
    match (style, negated) {
        (ExistsStyle::Exists | ExistsStyle::OfEachRow, false) => format!("EXISTS ({select_body})"),
        (ExistsStyle::Exists | ExistsStyle::OfEachRow, true) => {
            format!("NOT EXISTS ({select_body})")
        }
        (ExistsStyle::OneRowSubquery, false) => format!("(({select_body} LIMIT 1) IS NOT NULL)"),
        (ExistsStyle::OneRowSubquery, true) => format!("(({select_body} LIMIT 1) IS NULL)"),
    }
}

impl ScopePredicate {
    /// Compiles this RBAC scope predicate into a parameterized SQL boolean expression.
    pub fn compile(&self, alias: &str, binder: &mut ParamBinder) -> Result<String, DbError> {
        self.compile_with(alias, binder, ExistsStyle::Exists)
    }

    /// Compiles this RBAC scope predicate using one-row scalar sub-selects instead of `EXISTS`
    /// so nested `OR` branches inside AI run privacy filters stay cheap for PostgreSQL to plan.
    pub(crate) fn compile_one_row(
        &self,
        alias: &str,
        binder: &mut ParamBinder,
    ) -> Result<String, DbError> {
        self.compile_with(alias, binder, ExistsStyle::OneRowSubquery)
    }

    /// Whether PostgreSQL may start from it and find the rows, as by their label or their owner.
    /// Any other, as one of several ways to a row, is only weighed of each row that it has found.
    pub(super) fn finds_rows(&self) -> bool {
        match self {
            Self::False
            | Self::HasAnyLabel { .. }
            | Self::OwnedByGrant { .. }
            | Self::InOwnedRecords { or_null: false, .. }
            | Self::ParentListReadable { on_one: true, .. }
            | Self::ParentReadable { .. }
            | Self::ColumnIn { .. }
            | Self::ProjectHasRecord { .. } => true,
            Self::KeyLinkedToAnyLabel { kinds, .. } => kinds.len() == 1,
            Self::Or(ways) => matches!(ways.as_slice(), [only] if only.finds_rows()),
            Self::And(all) => all.iter().any(Self::finds_rows),
            _ => false,
        }
    }

    /// Whether it looks for the labels of each row, or of the record that a row is a part of.
    pub(super) fn reads_labels(&self) -> bool {
        match self {
            Self::HasAnyLabel { .. }
            | Self::NotHasAnyLabel { .. }
            | Self::KeyLinkedToAnyLabel { .. }
            | Self::KeyLinkedToNoLabel { .. } => true,
            Self::ParentReadable {
                parent_predicates: all,
                ..
            }
            | Self::ParentListReadable {
                parent_predicates: all,
                ..
            }
            | Self::Or(all)
            | Self::And(all) => all.iter().any(Self::reads_labels),
            _ => false,
        }
    }

    pub(super) fn compile_with(
        &self,
        alias: &str,
        binder: &mut ParamBinder,
        style: ExistsStyle,
    ) -> Result<String, DbError> {
        match self {
            Self::False => Ok("FALSE".to_string()),
            Self::AllColumnsNull(cols) => {
                if cols.is_empty() {
                    return Ok("TRUE".to_string());
                }
                let mut parts = Vec::with_capacity(cols.len());
                for col in cols {
                    let qcol = quote_ident(col)?;
                    parts.push(format!("{alias}.{qcol} IS NULL"));
                }
                Ok(format!("({})", parts.join(" AND ")))
            }
            Self::ColumnIn { column, values } => compile_column_in(alias, column, values, binder),
            Self::ColumnIs { column, id } => {
                let p = binder.push(SqlParam::Uuid(*id));
                let is = format!("{alias}.{} = {p}::uuid", quote_ident(column)?);
                Ok(as_a_check(&is))
            }
            Self::AboveOtherColumnTimes {
                column,
                other,
                times,
            } => {
                let (column, other) = (quote_ident(column)?, quote_ident(other)?);
                let p = binder.push(SqlParam::F64(*times));
                Ok(format!(
                    "({alias}.{column} > {p}::float8 * {alias}.{other})"
                ))
            }
            Self::NotHasAnyLabel {
                join_table,
                source_fk,
                target_fk,
                label_ids,
            } => {
                if label_ids.is_empty() {
                    return Ok("TRUE".to_string());
                }
                let jt = quote_ident(join_table)?;
                let sfk = quote_ident(source_fk)?;
                let tfk = quote_ident(target_fk)?;
                let sub = binder.next_alias("lb");
                let p = binder.push(SqlParam::UuidArray(label_ids.clone()));
                Ok(format_exists(
                    true,
                    &format!(
                        "SELECT 1 FROM {jt} {sub} WHERE {sub}.{sfk} = {alias}.\"_id\" AND {sub}.{tfk} = ANY({p}::uuid[])"
                    ),
                    style,
                ))
            }
            Self::KeyLinkedToNoLabel {
                column,
                kinds,
                label_ids,
            } => {
                if label_ids.is_empty() || kinds.is_empty() {
                    return Ok("TRUE".to_string());
                }
                let named = format!("{alias}.{}", quote_ident(column)?);
                let linked = compile_linked_to_any(&named, kinds, label_ids, binder, style)?;
                if !asks_each_kind_first(kinds, style) {
                    return Ok(format!("({named} IS NULL OR NOT ({linked}))"));
                }
                // PostgreSQL takes each kind for true of half of the rows, and so none of many for
                // true of a single row. Then it would look each row up by itself. Of a `CASE` it
                // expects half of the rows, and reads the labels once.
                Ok(format!("CASE WHEN {linked} THEN FALSE ELSE TRUE END"))
            }
            Self::KeyLinkedToAnyLabel {
                column,
                kinds,
                label_ids,
            } => {
                if label_ids.is_empty() || kinds.is_empty() {
                    return Ok("FALSE".to_string());
                }
                let named = format!("{alias}.{}", quote_ident(column)?);
                let linked = compile_linked_to_any(&named, kinds, label_ids, binder, style)?;
                // A row that names nothing is not looked up in the labels of every kind.
                Ok(format!("({named} IS NOT NULL AND ({linked}))"))
            }
            Self::HasAnyLabel {
                join_table,
                source_fk,
                target_fk,
                label_ids,
            } => {
                if label_ids.is_empty() {
                    return Ok("FALSE".to_string());
                }
                let jt = quote_ident(join_table)?;
                let sfk = quote_ident(source_fk)?;
                let tfk = quote_ident(target_fk)?;
                let sub = binder.next_alias("lg");
                let p = binder.push(SqlParam::UuidArray(label_ids.clone()));
                Ok(format_exists(
                    false,
                    &format!(
                        "SELECT 1 FROM {jt} {sub} WHERE {sub}.{sfk} = {alias}.\"_id\" AND {sub}.{tfk} = ANY({p}::uuid[])"
                    ),
                    style,
                ))
            }
            Self::OwnedByGrant {
                owner_user_table,
                owner_team_table,
                fk_column,
                user_id,
                grant_team_ids,
            } => compile_owned_by_grant(
                &mut CompileCtx {
                    alias,
                    binder,
                    style,
                },
                owner_user_table,
                owner_team_table,
                fk_column,
                *user_id,
                grant_team_ids,
            ),
            Self::InOwnedRecords {
                column,
                kinds,
                user_id,
                grant_team_ids,
                project_id,
                also_ids,
                or_null,
            } => compile_in_owned_records(
                &mut CompileCtx {
                    alias,
                    binder,
                    style,
                },
                InOwnedRecordsSpec {
                    column,
                    kinds,
                    user_id: *user_id,
                    grant_team_ids,
                    project_id: *project_id,
                    also_ids,
                    or_null: *or_null,
                },
            ),
            Self::ParentListReadable {
                join_table,
                child_fk,
                parent_fk,
                parent_table,
                parent_predicates,
                on_one,
                is_live,
            } => {
                let (jt, pt) = (quote_ident(join_table)?, quote_ident(parent_table)?);
                let (child, parent) = (quote_ident(child_fk)?, quote_ident(parent_fk)?);
                let (link, sub) = (binder.next_alias("pl"), binder.next_alias("pr"));
                let mut conds = vec![format!("{link}.{child} = {alias}.\"_id\"")];
                if *is_live {
                    conds.push(format!("{sub}.\"deletedAt\" IS NULL"));
                }
                for pred in parent_predicates {
                    conds.push(pred.compile_with(&sub, binder, style)?);
                }
                Ok(format_exists(
                    !*on_one,
                    &format!(
                        "SELECT 1 FROM {jt} {link} JOIN {pt} {sub} ON {sub}.\"_id\" = {link}.{parent} WHERE {}",
                        conds.join(" AND ")
                    ),
                    style,
                ))
            }
            Self::ParentReadable {
                child_fk_column,
                parent_table,
                parent_predicates,
            } => {
                let fk = quote_ident(child_fk_column)?;
                let pt = quote_ident(parent_table)?;
                let sub = binder.next_alias("pr");
                let mut conds = vec![
                    format!("{sub}.\"_id\" = {alias}.{fk}"),
                    format!("{sub}.\"deletedAt\" IS NULL"),
                ];
                for pred in parent_predicates {
                    conds.push(pred.compile_with(&sub, binder, style)?);
                }
                Ok(format_exists(
                    false,
                    &format!("SELECT 1 FROM {pt} {sub} WHERE {}", conds.join(" AND ")),
                    style,
                ))
            }
            Self::LinkedToNothing {
                join_table,
                source_fk,
            } => {
                let (jt, sfk) = (quote_ident(join_table)?, quote_ident(source_fk)?);
                let sub = binder.next_alias("ln");
                Ok(format_exists(
                    true,
                    &format!("SELECT 1 FROM {jt} {sub} WHERE {sub}.{sfk} = {alias}.\"_id\""),
                    style,
                ))
            }
            Self::NamedByNone { table, column } => {
                let (table, column) = (quote_ident(table)?, quote_ident(column)?);
                let sub = binder.next_alias("nn");
                Ok(format_exists(
                    true,
                    &format!(
                        "SELECT 1 FROM {table} {sub} WHERE {sub}.{column} = {alias}.\"_id\" AND {sub}.\"projectId\" = {alias}.\"projectId\" AND {sub}.\"deletedAt\" IS NULL"
                    ),
                    style,
                ))
            }
            Self::ProjectHasRecord {
                table,
                project_id,
                predicates,
            } => {
                let table = quote_ident(table)?;
                let sub = binder.next_alias("ph");
                let project = binder.push(SqlParam::Uuid(*project_id));
                let mut conds = vec![
                    format!("{sub}.\"projectId\" = {project}"),
                    format!("{sub}.\"deletedAt\" IS NULL"),
                ];
                for pred in predicates {
                    conds.push(pred.compile_with(&sub, binder, style)?);
                }
                Ok(format_exists(
                    false,
                    &format!("SELECT 1 FROM {table} {sub} WHERE {}", conds.join(" AND ")),
                    style,
                ))
            }
            Self::MadeByOrShared {
                person,
                said_in,
                shared,
            } => {
                let person = binder.push(SqlParam::Uuid(*person));
                let shared = binder.push(SqlParam::Text(shared.clone()));
                let said_in = quote_ident(said_in)?;
                Ok(format!(
                    "({alias}.\"createdByUserId\" = {person} OR {alias}.{said_in} -> {shared}::text = 'true'::jsonb)"
                ))
            }
            Self::KeptOnDelete { kept, stays } => {
                let not = if *stays { "" } else { "NOT " };
                Ok(format!("{not}{}", kept.compile(alias, binder)))
            }
            Self::PrivateRecord(condition) => condition.compile(alias, binder),
            Self::AiRun(condition) => condition.compile(alias, binder),
            Self::ReadAudience(condition) => condition.compile(alias, binder),
            Self::Whose(condition) => condition.compile(alias, binder),
            Self::NotPendingInvitee(reader) => Ok(
                crate::pending_invitee_profiles::not_pending_sql(alias, *reader, binder),
            ),
            Self::Or(items) => {
                if items.is_empty() {
                    return Ok("FALSE".to_string());
                }
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    parts.push(item.compile_with(alias, binder, style)?);
                }
                Ok(format!("({})", parts.join(" OR ")))
            }
            Self::And(items) => {
                if items.is_empty() {
                    return Ok("TRUE".to_string());
                }
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    parts.push(item.compile_with(alias, binder, style)?);
                }
                Ok(format!("({})", parts.join(" AND ")))
            }
        }
    }
}

/// The rows aliased `alias` whose `column` is one of `values`.
fn compile_column_in(
    alias: &str,
    column: &str,
    values: &[String],
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if values.is_empty() {
        return Ok("FALSE".to_string());
    }
    let column = quote_ident(column)?;
    let p = binder.push(SqlParam::TextArray(values.to_vec()));
    Ok(format!("({alias}.{column} = ANY({p}::text[]))"))
}

/// The record `alias` with its project, which an owner row names both of to make somebody its owner.
/// One that names a record of another project, as an earlier release could store, makes nobody one.
/// Nor does any for a record of no project, such as the probes and AI agents that OneUptime runs
/// for everybody: nobody in a project owns those.
pub(crate) fn record_in_project(alias: &str) -> String {
    format!("({alias}.\"_id\", {alias}.\"projectId\")")
}

/// That the owner row `row` is of the project of the record `alias`, which it names.
pub(super) fn is_of_its_project(row: &str, alias: &str) -> String {
    as_a_check(&format!("{row}.\"projectId\" = {alias}.\"projectId\""))
}

/// The record `alias` as it is looked for among owner rows ([`record_in_project`]): without its
/// project where that is known, which the owner rows are held to then.
pub(super) struct OwnedRecord<'a> {
    alias: &'a str,
    /// The project that the record is held to, as SQL.
    project: Option<String>,
}

impl<'a> OwnedRecord<'a> {
    pub(super) fn new(alias: &'a str, binder: &mut ParamBinder) -> Self {
        let project = binder.project_of(alias);
        let project = project.map(|project| binder.push(SqlParam::Uuid(project)));
        Self { alias, project }
    }

    /// The records that `row` of the owner table `owners` names in `fk`, where it is `owned_by`.
    pub(super) fn select(&self, owners: &str, row: &str, fk: &str, owned_by: &str) -> String {
        let (project, held) = match &self.project {
            None => (format!(", {row}.\"projectId\""), String::new()),
            Some(project) => {
                let same = as_a_check(&format!("{row}.\"projectId\" = {project}"));
                (String::new(), format!(" AND {same}"))
            }
        };
        format!(
            "SELECT {row}.{fk}{project} FROM {owners} {row} WHERE {row}.\"deletedAt\" IS NULL{owned_by}{held}"
        )
    }

    /// That one of `selects` holds it.
    pub(super) fn is_in(&self, selects: &[String]) -> String {
        let named = match self.project {
            None => record_in_project(self.alias),
            Some(_) => format!("{}.\"_id\"", self.alias),
        };
        format!("{named} IN ({})", selects.join(" UNION ALL "))
    }
}

struct CompileCtx<'a> {
    alias: &'a str,
    binder: &'a mut ParamBinder,
    style: ExistsStyle,
}

/// Compiles `ScopePredicate::OwnedByGrant`: uncorrelated `IN (SELECT ... UNION ALL ...)` for
/// top-level queries, or a look-up of the one row by the other styles.
fn compile_owned_by_grant(
    ctx: &mut CompileCtx<'_>,
    owner_user_table: &str,
    owner_team_table: &str,
    fk_column: &str,
    user_id: Option<Uuid>,
    grant_team_ids: &[Uuid],
) -> Result<String, DbError> {
    let fk = quote_ident(fk_column)?;
    let alias = ctx.alias;
    if ctx.style != ExistsStyle::Exists {
        let mut branches = Vec::new();
        if let Some(uid) = user_id {
            let ut = quote_ident(owner_user_table)?;
            let sub = ctx.binder.next_alias("ou");
            let p = ctx.binder.push(SqlParam::Uuid(uid));
            branches.push(format_exists(
                false,
                &format!(
                    "SELECT 1 FROM {ut} {sub} WHERE {sub}.{fk} = {alias}.\"_id\" AND {} AND {sub}.\"deletedAt\" IS NULL AND {sub}.\"userId\" = {p}", is_of_its_project(&sub, alias)
                ),
                ctx.style,
            ));
        }
        if !grant_team_ids.is_empty() {
            let tt = quote_ident(owner_team_table)?;
            let sub = ctx.binder.next_alias("ot");
            let p = ctx
                .binder
                .push(SqlParam::UuidArray(grant_team_ids.to_vec()));
            branches.push(format_exists(
                false,
                &format!(
                    "SELECT 1 FROM {tt} {sub} WHERE {sub}.{fk} = {alias}.\"_id\" AND {} AND {sub}.\"deletedAt\" IS NULL AND {sub}.\"teamId\" = ANY({p}::uuid[])", is_of_its_project(&sub, alias)
                ),
                ctx.style,
            ));
        }
        return if branches.is_empty() {
            Ok("FALSE".to_string())
        } else {
            Ok(format!("({})", branches.join(" OR ")))
        };
    }
    if user_id.is_none() && grant_team_ids.is_empty() {
        return Ok("FALSE".to_string());
    }
    let record = OwnedRecord::new(alias, ctx.binder);
    let mut selects = Vec::new();
    if let Some(uid) = user_id {
        let ut = quote_ident(owner_user_table)?;
        let sub = ctx.binder.next_alias("ou");
        let p = ctx.binder.push(SqlParam::Uuid(uid));
        let owned_by = format!(" AND {sub}.\"userId\" = {p}");
        selects.push(record.select(&ut, &sub, &fk, &owned_by));
    }
    if !grant_team_ids.is_empty() {
        let tt = quote_ident(owner_team_table)?;
        let sub = ctx.binder.next_alias("ot");
        let p = ctx
            .binder
            .push(SqlParam::UuidArray(grant_team_ids.to_vec()));
        let owned_by = format!(" AND {sub}.\"teamId\" = ANY({p}::uuid[])");
        selects.push(record.select(&tt, &sub, &fk, &owned_by));
    }
    Ok(record.is_in(&selects))
}

struct InOwnedRecordsSpec<'a> {
    column: &'a str,
    kinds: &'a [OwnerTables],
    user_id: Option<Uuid>,
    grant_team_ids: &'a [Uuid],
    project_id: Option<Uuid>,
    also_ids: &'a [Uuid],
    or_null: bool,
}

/// Compiles `ScopePredicate::InOwnedRecords`: uncorrelated `IN (SELECT ... UNION ALL ...)` for
/// top-level queries, or a look-up of the one record by the other styles.
fn compile_in_owned_records(
    ctx: &mut CompileCtx<'_>,
    spec: InOwnedRecordsSpec<'_>,
) -> Result<String, DbError> {
    let named = format!("{}.{}", ctx.alias, quote_ident(spec.column)?);
    let mut owned_selects = Vec::new();
    let mut branches = Vec::new();
    for kind in spec.kinds {
        let fk = quote_ident(&kind.fk_column)?;
        let mut owned = Vec::new();
        if let Some(uid) = spec.user_id {
            let sub = ctx.binder.next_alias("io");
            let p = ctx.binder.push(SqlParam::Uuid(uid));
            let owned_by = format!("{sub}.\"userId\" = {p}");
            owned.push((quote_ident(&kind.user_table)?, sub, owned_by));
        }
        if !spec.grant_team_ids.is_empty() {
            let sub = ctx.binder.next_alias("io");
            let p = ctx
                .binder
                .push(SqlParam::UuidArray(spec.grant_team_ids.to_vec()));
            let owned_by = format!("{sub}.\"teamId\" = ANY({p}::uuid[])");
            owned.push((quote_ident(&kind.team_table)?, sub, owned_by));
        }
        for (table, sub, owned_by) in owned {
            let in_project = match spec.project_id {
                Some(pid) => {
                    let p = ctx.binder.push(SqlParam::Uuid(pid));
                    format!(" AND {sub}.\"projectId\" = {p}")
                }
                None => String::new(),
            };
            if ctx.style != ExistsStyle::Exists {
                branches.push(format_exists(
                    false,
                    &format!(
                        "SELECT 1 FROM {table} {sub} WHERE {sub}.{fk} = {named} AND {sub}.\"deletedAt\" IS NULL AND {owned_by}{in_project}"
                    ),
                    ctx.style,
                ));
            } else {
                owned_selects.push(format!(
                    "SELECT {sub}.{fk} FROM {table} {sub} WHERE {sub}.\"deletedAt\" IS NULL AND {owned_by}{in_project}"
                ));
            }
        }
    }
    if ctx.style != ExistsStyle::Exists {
        if !spec.also_ids.is_empty() {
            let p = ctx.binder.push(SqlParam::UuidArray(spec.also_ids.to_vec()));
            branches.push(format!("{named} = ANY({p}::uuid[])"));
        }
    } else if !owned_selects.is_empty() {
        if !spec.also_ids.is_empty() {
            let p = ctx.binder.push(SqlParam::UuidArray(spec.also_ids.to_vec()));
            owned_selects.push(format!("SELECT unnest({p}::uuid[])"));
        }
        branches.push(format!(
            "{named} IN ({})",
            owned_selects.join(" UNION ALL ")
        ));
    } else if !spec.also_ids.is_empty() {
        let p = ctx.binder.push(SqlParam::UuidArray(spec.also_ids.to_vec()));
        branches.push(format!("{named} = ANY({p}::uuid[])"));
    }
    if spec.or_null {
        branches.push(format!("{named} IS NULL"));
    }
    if branches.is_empty() {
        Ok("FALSE".to_string())
    } else if branches.len() == 1 && ctx.style == ExistsStyle::Exists {
        Ok(branches.remove(0))
    } else {
        Ok(format!("({})", branches.join(" OR ")))
    }
}

/// Whether each of `kinds` is asked first if any of its records carries one of the labels. Most of
/// many have none, as of the 43 that an item of the inventory may be a record of. PostgreSQL finds
/// that out once, and then looks no row up there. It makes two reads of one, so it is for the
/// statements alone that have too many of them to stay prepared as it is.
fn asks_each_kind_first(kinds: &[LabelJoin], style: ExistsStyle) -> bool {
    kinds.len() > MOST_READS_KEPT && style != ExistsStyle::OneRowSubquery
}

/// Whether the record the SQL expression `named` names carries one of `label_ids`, in the join
/// table of any of `kinds` (Node's `QueryHelper.getRecordsLinkedToAnySql`). An id names one record
/// in the whole database, so it can only match the labels of the record it names.
fn compile_linked_to_any(
    named: &str,
    kinds: &[LabelJoin],
    label_ids: &[Uuid],
    binder: &mut ParamBinder,
    style: ExistsStyle,
) -> Result<String, DbError> {
    let labels = binder.push(SqlParam::UuidArray(label_ids.to_vec()));
    let asks_first = asks_each_kind_first(kinds, style);
    let mut linked = Vec::with_capacity(kinds.len());
    for kind in kinds {
        let join_table = quote_ident(&kind.join_table)?;
        let record = quote_ident(&kind.source_fk)?;
        let label = quote_ident(&kind.target_fk)?;
        let sub = binder.next_alias("kl");
        let carries = format_exists(
            false,
            &format!(
                "SELECT 1 FROM {join_table} {sub} WHERE {sub}.{record} = {named} AND {sub}.{label} = ANY({labels}::uuid[])"
            ),
            style,
        );
        linked.push(if asks_first {
            format!(
                "(EXISTS (SELECT 1 FROM {join_table} {sub} WHERE {sub}.{label} = ANY({labels}::uuid[])) AND {carries})"
            )
        } else {
            carries
        });
    }
    Ok(linked.join(" OR "))
}
