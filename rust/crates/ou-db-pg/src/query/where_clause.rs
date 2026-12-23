//! WHERE clause, scope predicate, relation filter, JSONB, and scalar column filter SQL compilation.

use super::*;
use crate::labelled_references::LabelJoin;
use crate::metadata::{
    find_column, find_link_table_relation, find_relation, join_table_columns, target_table_of,
    OwnerTableRegistry,
};
use crate::props::{DbError, InteractionProps};
use ou_schema_ir::{PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor};
use ou_wire::ObjectType;
use serde_json::{Map, Value};
use std::collections::HashSet;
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
    /// Excludes `User` rows whose accounts only have pending (unaccepted) invitations in the
    /// reader's projects (`PendingInviteeProfiles.getNotPendingCondition`).
    NotPendingInvitee(crate::pending_invitee_profiles::ProfileReader),
    /// All listed columns on the current table are `NULL` (Node's
    /// `ReadPermission.getGrantedLabelsCondition` unlinked-row branch).
    AllColumnsNull(Vec<String>),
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

impl ScopePredicate {
    /// Compiles this RBAC scope predicate into a parameterized SQL boolean expression.
    pub fn compile(&self, alias: &str, binder: &mut ParamBinder) -> Result<String, DbError> {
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
                Ok(format!(
                    "NOT EXISTS (SELECT 1 FROM {jt} {sub} WHERE {sub}.{sfk} = {alias}.\"_id\" AND {sub}.{tfk} = ANY({p}::uuid[]))"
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
                let linked = compile_linked_to_any(&named, kinds, label_ids, binder)?;
                Ok(format!("({named} IS NULL OR NOT ({linked}))"))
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
                let linked = compile_linked_to_any(&named, kinds, label_ids, binder)?;
                Ok(format!("({linked})"))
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
                Ok(format!(
                    "EXISTS (SELECT 1 FROM {jt} {sub} WHERE {sub}.{sfk} = {alias}.\"_id\" AND {sub}.{tfk} = ANY({p}::uuid[]))"
                ))
            }
            Self::OwnedByGrant {
                owner_user_table,
                owner_team_table,
                fk_column,
                user_id,
                grant_team_ids,
            } => {
                let fk = quote_ident(fk_column)?;
                let mut branches = Vec::new();
                if let Some(uid) = user_id {
                    let ut = quote_ident(owner_user_table)?;
                    let sub = binder.next_alias("ou");
                    let p = binder.push(SqlParam::Uuid(*uid));
                    branches.push(format!(
                        "EXISTS (SELECT 1 FROM {ut} {sub} WHERE {sub}.{fk} = {alias}.\"_id\" AND {sub}.\"deletedAt\" IS NULL AND {sub}.\"userId\" = {p})"
                    ));
                }
                if !grant_team_ids.is_empty() {
                    let tt = quote_ident(owner_team_table)?;
                    let sub = binder.next_alias("ot");
                    let p = binder.push(SqlParam::UuidArray(grant_team_ids.clone()));
                    branches.push(format!(
                        "EXISTS (SELECT 1 FROM {tt} {sub} WHERE {sub}.{fk} = {alias}.\"_id\" AND {sub}.\"deletedAt\" IS NULL AND {sub}.\"teamId\" = ANY({p}::uuid[]))"
                    ));
                }
                if branches.is_empty() {
                    Ok("FALSE".to_string())
                } else {
                    Ok(format!("({})", branches.join(" OR ")))
                }
            }
            Self::InOwnedRecords {
                column,
                kinds,
                user_id,
                grant_team_ids,
                project_id,
                also_ids,
                or_null,
            } => {
                let named = format!("{alias}.{}", quote_ident(column)?);
                let mut branches = Vec::new();
                for kind in kinds {
                    let fk = quote_ident(&kind.fk_column)?;
                    // Each owner table's rows naming the row's record, as Node's
                    // getOwnedRecordIdsSelect reads them: of the caller, or of one of the teams.
                    let mut owned = Vec::new();
                    if let Some(uid) = user_id {
                        let sub = binder.next_alias("io");
                        let p = binder.push(SqlParam::Uuid(*uid));
                        let owned_by = format!("{sub}.\"userId\" = {p}");
                        owned.push((quote_ident(&kind.user_table)?, sub, owned_by));
                    }
                    if !grant_team_ids.is_empty() {
                        let sub = binder.next_alias("io");
                        let p = binder.push(SqlParam::UuidArray(grant_team_ids.clone()));
                        let owned_by = format!("{sub}.\"teamId\" = ANY({p}::uuid[])");
                        owned.push((quote_ident(&kind.team_table)?, sub, owned_by));
                    }
                    for (table, sub, owned_by) in owned {
                        let in_project = match project_id {
                            Some(pid) => {
                                let p = binder.push(SqlParam::Uuid(*pid));
                                format!(" AND {sub}.\"projectId\" = {p}")
                            }
                            None => String::new(),
                        };
                        branches.push(format!(
                            "EXISTS (SELECT 1 FROM {table} {sub} WHERE {sub}.{fk} = {named} AND {sub}.\"deletedAt\" IS NULL AND {owned_by}{in_project})"
                        ));
                    }
                }
                if !also_ids.is_empty() {
                    let p = binder.push(SqlParam::UuidArray(also_ids.clone()));
                    branches.push(format!("{named} = ANY({p}::uuid[])"));
                }
                if *or_null {
                    branches.push(format!("{named} IS NULL"));
                }
                if branches.is_empty() {
                    Ok("FALSE".to_string())
                } else {
                    Ok(format!("({})", branches.join(" OR ")))
                }
            }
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
                    conds.push(pred.compile(&sub, binder)?);
                }
                let negation = if *on_one { "" } else { "NOT " };
                Ok(format!(
                    "{negation}EXISTS (SELECT 1 FROM {jt} {link} JOIN {pt} {sub} ON {sub}.\"_id\" = {link}.{parent} WHERE {})",
                    conds.join(" AND ")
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
                    conds.push(pred.compile(&sub, binder)?);
                }
                Ok(format!(
                    "EXISTS (SELECT 1 FROM {pt} {sub} WHERE {})",
                    conds.join(" AND ")
                ))
            }
            Self::LinkedToNothing {
                join_table,
                source_fk,
            } => {
                let (jt, sfk) = (quote_ident(join_table)?, quote_ident(source_fk)?);
                let sub = binder.next_alias("ln");
                Ok(format!(
                    "NOT EXISTS (SELECT 1 FROM {jt} {sub} WHERE {sub}.{sfk} = {alias}.\"_id\")"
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
                    conds.push(pred.compile(&sub, binder)?);
                }
                Ok(format!(
                    "EXISTS (SELECT 1 FROM {table} {sub} WHERE {})",
                    conds.join(" AND ")
                ))
            }
            Self::PrivateRecord(condition) => condition.compile(alias, binder),
            Self::AiRun(condition) => condition.compile(alias, binder),
            Self::ReadAudience(condition) => condition.compile(alias, binder),
            Self::NotPendingInvitee(reader) => Ok(
                crate::pending_invitee_profiles::not_pending_sql(alias, *reader, binder),
            ),
            Self::Or(items) => {
                if items.is_empty() {
                    return Ok("FALSE".to_string());
                }
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    parts.push(item.compile(alias, binder)?);
                }
                Ok(format!("({})", parts.join(" OR ")))
            }
            Self::And(items) => {
                if items.is_empty() {
                    return Ok("TRUE".to_string());
                }
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    parts.push(item.compile(alias, binder)?);
                }
                Ok(format!("({})", parts.join(" AND ")))
            }
        }
    }
}

/// Whether the record the SQL expression `named` names carries one of `label_ids`, in the join
/// table of any of `kinds` (Node's `QueryHelper.getRecordsLinkedToAnySql`). An id names one record
/// in the whole database, so it can only match the labels of the record it names.
fn compile_linked_to_any(
    named: &str,
    kinds: &[LabelJoin],
    label_ids: &[Uuid],
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let labels = binder.push(SqlParam::UuidArray(label_ids.to_vec()));
    let mut linked = Vec::with_capacity(kinds.len());
    for kind in kinds {
        let join_table = quote_ident(&kind.join_table)?;
        let record = quote_ident(&kind.source_fk)?;
        let label = quote_ident(&kind.target_fk)?;
        let sub = binder.next_alias("kl");
        linked.push(format!(
            "EXISTS (SELECT 1 FROM {join_table} {sub} WHERE {sub}.{record} = {named} AND {sub}.{label} = ANY({labels}::uuid[]))"
        ));
    }
    Ok(linked.join(" OR "))
}

/// One scoped query branch (single tenant, or one project inside a multi-tenant ORed read).
#[derive(Debug, Clone, PartialEq)]
pub struct ScopedQueryBranch {
    /// Sanitized query map for this branch.
    pub query: Map<String, Value>,
    /// RBAC scope predicates ANDed onto this branch.
    pub scope_predicates: Vec<ScopePredicate>,
}

/// Options governing `WHERE` compilation.
#[derive(Debug, Clone, Copy, Default)]
pub struct WhereOptions {
    /// When `false` (default), appends `alias."deletedAt" IS NULL` if the table has `deletedAt`.
    pub include_deleted: bool,
    /// Internal guard forbidding `MultiSearch` inside nested relation filters.
    pub in_nested_relation: bool,
    /// Internal guard restricting `FilterGroups` to scalar-only filters.
    pub scalar_only: bool,
    /// In a read across projects, the project of the branch: whose grants say which related
    /// records a filter through a relation may compare (`related_columns::filter_conditions`).
    pub project: Option<Uuid>,
}

/// Compiles one or more `ScopedQueryBranch`es into a combined parameterized `WHERE` expression.
pub fn compile_branches_where(
    table: &PgTableDescriptor,
    alias: &str,
    branches: &[ScopedQueryBranch],
    props: &InteractionProps,
    include_deleted: bool,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if branches.is_empty() {
        return Ok("FALSE".to_string());
    }
    let opts = |branch: &ScopedQueryBranch| WhereOptions {
        include_deleted,
        project: table
            .tenant_column
            .filter(|_| props.is_multi_tenant_request)
            .and_then(|column| branch.query.get(column))
            .and_then(|project| extract_uuid(project).ok()),
        ..WhereOptions::default()
    };
    if let [only] = branches {
        return compile_single_branch_where(table, alias, only, props, opts(only), binder);
    }
    let mut compiled = Vec::with_capacity(branches.len());
    for branch in branches {
        let opts = opts(branch);
        let frag = compile_single_branch_where(table, alias, branch, props, opts, binder)?;
        compiled.push(format!("({frag})"));
    }
    Ok(format!("({})", compiled.join(" OR ")))
}

fn compile_single_branch_where(
    table: &PgTableDescriptor,
    alias: &str,
    branch: &ScopedQueryBranch,
    props: &InteractionProps,
    opts: WhereOptions,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let mut clauses = Vec::new();
    if !opts.include_deleted && find_column(table, "deletedAt").is_some() {
        clauses.push(format!("{alias}.\"deletedAt\" IS NULL"));
    }

    let retired = sanitize_retired_query(table, &branch.query);
    if retired.matches_nothing {
        return Ok("FALSE".to_string());
    }

    for (key, val) in &retired.query {
        let frag = compile_field_predicate(table, alias, key, val, props, opts, binder)?;
        clauses.push(frag);
    }

    for pred in &branch.scope_predicates {
        clauses.push(pred.compile(alias, binder)?);
    }

    if clauses.is_empty() {
        Ok("TRUE".to_string())
    } else {
        Ok(clauses.join(" AND "))
    }
}

fn compile_field_predicate(
    table: &PgTableDescriptor,
    alias: &str,
    key: &str,
    val: &Value,
    props: &InteractionProps,
    opts: WhereOptions,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    // 1. Composite top-level filters: owners (OwnedBy), linkedTo (LinkedTo), filterGroups (FilterGroups)
    if let Some((map, tag)) = val
        .as_object()
        .and_then(|m| Some((m, m.get("_type")?.as_str()?)))
    {
        match ObjectType::parse(tag) {
            Some(ObjectType::OwnedBy) => {
                composite_key(key, OWNED_BY_QUERY_KEY, "A filter by owners")?;
                if opts.scalar_only || opts.in_nested_relation {
                    return Err(DbError::BadData(
                        "OwnedBy filter is only permitted at the top level of a query.".to_string(),
                    ));
                }
                return compile_owned_by(table, alias, map, props, binder);
            }
            Some(ObjectType::LinkedTo) => {
                composite_key(key, LINKED_TO_QUERY_KEY, "A filter by linked records")?;
                if opts.scalar_only || opts.in_nested_relation {
                    return Err(DbError::BadData(
                        "LinkedTo filter is only permitted at the top level of a query."
                            .to_string(),
                    ));
                }
                return compile_linked_to(table, alias, map, binder);
            }
            Some(ObjectType::FilterGroups) => {
                composite_key(key, FILTER_GROUPS_QUERY_KEY, "A filter of several groups")?;
                if opts.scalar_only || opts.in_nested_relation {
                    return Err(DbError::BadData(
                        "FilterGroups cannot be nested inside another FilterGroups or relation filter."
                            .to_string(),
                    ));
                }
                return compile_filter_groups(table, alias, map, props, binder);
            }
            Some(ObjectType::MultiSearch) => {
                if opts.in_nested_relation {
                    return Err(DbError::BadData(
                        "MultiSearch is not allowed inside nested relation filters.".to_string(),
                    ));
                }
                return compile_multi_search(table, alias, map, binder);
            }
            _ => {}
        }
    }

    // A composite filter is told by its type alone: a plain value under "owners", "linkedTo"
    // or "filterGroups" is a filter on a column of that name, which no table holds.

    // 2. Relation filters (Many-to-One & Many-to-Many)
    if let Some(rel) = find_relation(table, key) {
        if opts.scalar_only {
            return Err(DbError::BadData(format!(
                "Relation filter '{key}' is not allowed inside FilterGroups (scalar columns only)."
            )));
        }
        return compile_held_relation_filter(table, alias, (rel, opts), val, props, binder);
    }

    // 3. Scalar / JSONB column filters
    let col = find_column(table, key).ok_or_else(|| {
        DbError::BadData(format!(
            "Unknown query column '{key}' on '{}'.",
            table.table_name
        ))
    })?;

    if col.sql_type == "jsonb" {
        if let Some(obj) = val.as_object() {
            if obj.get("_type").is_none() {
                return compile_jsonb_object_filter(alias, col, obj, binder);
            }
        }
    }

    if opts.in_nested_relation
        && table.table_name == crate::pending_invitee_profiles::USER_TABLE_NAME
        && col.name == crate::pending_invitee_profiles::ADDRESS_COLUMN
        && !val.is_null()
        && !crate::pending_invitee_profiles::sees_every_profile(props)
    {
        if let Some(reader) = crate::pending_invitee_profiles::profile_reader(props, None, None) {
            let preferred_project_id =
                crate::pending_invitee_profiles::reader_project_id(props, None, None);
            let shown_expr = crate::pending_invitee_profiles::shown_address_sql(
                alias,
                reader,
                preferred_project_id,
                binder,
            );
            return compile_scalar_expr_filter(&shown_expr, col, val, binder);
        }
    }

    compile_scalar_column_filter(table.table_name, alias, col, val, binder)
}

/// The key a filter of owners, of linked records or of several groups goes under.
const OWNED_BY_QUERY_KEY: &str = "owners";
const LINKED_TO_QUERY_KEY: &str = "linkedTo";
const FILTER_GROUPS_QUERY_KEY: &str = "filterGroups";

/// A composite filter under a key other than its own is refused, as Node refuses it
/// (QueryUtil, QueryPermission).
fn composite_key(key: &str, own_key: &str, filter: &str) -> Result<(), DbError> {
    if key == own_key {
        return Ok(());
    }
    Err(DbError::BadData(format!(
        "{filter} goes under \"{own_key}\", not \"{key}\"."
    )))
}

fn compile_multi_search(
    table: &PgTableDescriptor,
    alias: &str,
    map: &Map<String, Value>,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let term = map.get("value").and_then(Value::as_str).unwrap_or("");
    let fields = map
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| DbError::BadData("MultiSearch requires a 'fields' array.".to_string()))?;
    if fields.is_empty() {
        return Err(DbError::BadData(
            "MultiSearch requires at least one field.".to_string(),
        ));
    }
    let like_val = format!("%{}%", escape_like_literal(term));
    let p = binder.push(SqlParam::Text(like_val));
    let mut parts = Vec::with_capacity(fields.len());
    for f in fields {
        let name = f.as_str().ok_or_else(|| {
            DbError::BadData("MultiSearch field name must be string.".to_string())
        })?;
        let col = find_column(table, name).ok_or_else(|| {
            DbError::BadData(format!(
                "Unknown MultiSearch column '{name}' on '{}'.",
                table.table_name
            ))
        })?;
        let col_expr = column_expr_sql(table.table_name, col.name, alias)?;
        parts.push(format!("CAST({col_expr} AS TEXT) ILIKE {p} ESCAPE '\\'"));
    }
    Ok(format!("({})", parts.join(" OR ")))
}

/// The table a relation points at. The schema gives every relation's target a table; a
/// relation whose target is not one is refused rather than followed.
pub(super) fn relation_target(
    rel: &PgRelationDescriptor,
) -> Result<&'static PgTableDescriptor, DbError> {
    target_table_of(rel).ok_or_else(|| {
        DbError::BadData(format!(
            "Unknown target table '{}' for relation '{}'.",
            rel.target_table, rel.property_name
        ))
    })
}

/// The column of a many-to-one relation holding the related row's id (the schema gives every
/// one a join column).
pub(super) fn m2o_join_column(rel: &PgRelationDescriptor) -> Result<&'static str, DbError> {
    rel.join_column.ok_or_else(|| {
        DbError::BadData(format!(
            "Many-to-One relation '{}' has no join column.",
            rel.property_name
        ))
    })
}

/// The join table of a many-to-many relation (the schema gives every one a join table).
pub(super) fn m2m_join_table(rel: &PgRelationDescriptor) -> Result<&'static str, DbError> {
    rel.join_table.ok_or_else(|| {
        DbError::BadData(format!(
            "Many-to-Many relation '{}' has no join table.",
            rel.property_name
        ))
    })
}

/// A filter of the request's own through the relation `rel` (`compile_held_relation_filter`).
#[cfg(test)]
pub(super) fn compile_relation_filter(
    table: &PgTableDescriptor,
    alias: &str,
    rel: &PgRelationDescriptor,
    val: &Value,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let opts = WhereOptions::default();
    compile_held_relation_filter(table, alias, (rel, opts), val, props, binder)
}

/// A filter through the relation `rel` of `table`, a filter of the request's own or one a level
/// deeper (`in_nested_relation`): the related records it matches are those the caller sees, where
/// the relation is to private records (`record_privacy::relation_conditions`, Node's
/// `PrivateRecordReadFilter.addToRelationFilters`), and those they read the columns it compares
/// on (`related_columns::filter_conditions`), in a read, a count, an update and a delete.
fn compile_held_relation_filter(
    table: &PgTableDescriptor,
    alias: &str,
    (rel, opts): (&PgRelationDescriptor, WhereOptions),
    val: &Value,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if rel.relation_type == "many-to-one" {
        let fk = m2o_join_column(rel)?;
        let fk_col = find_column(table, fk).ok_or_else(|| {
            DbError::BadData(format!(
                "Missing FK column '{fk}' on '{}'.",
                table.table_name
            ))
        })?;
        // Rewrite bare UUID, ObjectID, null, IsNull, NotNull, or scalar operator on FK directly!
        if val.is_null()
            || val.is_string()
            || val
                .as_object()
                .is_some_and(|m| m.get("_type").and_then(Value::as_str).is_some())
        {
            return compile_scalar_column_filter(table.table_name, alias, fk_col, val, binder);
        }
        // Nested relation object filter: EXISTS subquery (no row duplication)
        let nested_map = val.as_object().ok_or_else(|| {
            DbError::BadData(format!(
                "Invalid filter on relation '{}'.",
                rel.property_name
            ))
        })?;
        let target = relation_target(rel)?;
        let sub_alias = binder.next_alias("m2o");
        let target_ident = quote_table_ident(target.table_name)?;
        let qfk = quote_ident(fk)?;
        let nested_branch = related_branch(table, (rel, opts), target, nested_map, props);
        let nested_where = compile_single_branch_where(
            target,
            &sub_alias,
            &nested_branch,
            props,
            WhereOptions {
                in_nested_relation: true,
                project: opts.project,
                ..WhereOptions::default()
            },
            binder,
        )?;
        return Ok(format!(
            "EXISTS (SELECT 1 FROM {target_ident} {sub_alias} WHERE {sub_alias}.\"_id\" = {alias}.{qfk} AND ({nested_where}))"
        ));
    }

    // Many-to-Many (EntityArray) subquery avoiding row-multiplying JOINs!
    let join_table = m2m_join_table(rel)?;
    let (src_fk, dst_fk) = join_table_columns(table, rel);
    let q_jt = quote_ident(join_table)?;
    let q_src = quote_ident(&src_fk)?;
    let q_dst = quote_ident(&dst_fk)?;

    match val {
        Value::Null => {
            let sub = binder.next_alias("m2m");
            Ok(format!(
                "NOT EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\")"
            ))
        }
        Value::String(_) => {
            let id = extract_uuid(val)?;
            let sub = binder.next_alias("m2m");
            let p = binder.push(SqlParam::Uuid(id));
            Ok(format!(
                "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = {p})"
            ))
        }
        Value::Array(items) => {
            let ids = parse_uuid_list(items)?;
            if ids.is_empty() {
                return Ok("FALSE".to_string());
            }
            let sub = binder.next_alias("m2m");
            let p = binder.push(SqlParam::UuidArray(ids));
            Ok(format!(
                "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = ANY({p}::uuid[]))"
            ))
        }
        Value::Object(map) => {
            if let Some(tag) = map.get("_type").and_then(Value::as_str) {
                match ObjectType::parse(tag) {
                    Some(ObjectType::ObjectID) => {
                        let id = extract_uuid(val)?;
                        let sub = binder.next_alias("m2m");
                        let p = binder.push(SqlParam::Uuid(id));
                        return Ok(format!(
                            "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = {p})"
                        ));
                    }
                    Some(ObjectType::IsNull) => {
                        let sub = binder.next_alias("m2m");
                        return Ok(format!(
                            "NOT EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\")"
                        ));
                    }
                    Some(ObjectType::NotNull) => {
                        let sub = binder.next_alias("m2m");
                        return Ok(format!(
                            "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\")"
                        ));
                    }
                    Some(ObjectType::Includes) => {
                        let arr = map.get("value").and_then(Value::as_array).ok_or_else(|| {
                            DbError::BadData("Includes requires an array value.".to_string())
                        })?;
                        let ids = parse_uuid_list(arr)?;
                        if ids.is_empty() {
                            return Ok("FALSE".to_string());
                        }
                        let sub = binder.next_alias("m2m");
                        let p = binder.push(SqlParam::UuidArray(ids));
                        return Ok(format!(
                            "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = ANY({p}::uuid[]))"
                        ));
                    }
                    Some(ObjectType::IncludesNone | ObjectType::IncludesNoneOrNull) => {
                        let arr = map.get("value").and_then(Value::as_array).ok_or_else(|| {
                            DbError::BadData("IncludesNone requires an array value.".to_string())
                        })?;
                        let ids = parse_uuid_list(arr)?;
                        if ids.is_empty() {
                            return Ok("TRUE".to_string());
                        }
                        let sub = binder.next_alias("m2m");
                        let p = binder.push(SqlParam::UuidArray(ids));
                        return Ok(format!(
                            "NOT EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = ANY({p}::uuid[]))"
                        ));
                    }
                    Some(ObjectType::IncludesAll) => {
                        let arr = map.get("value").and_then(Value::as_array).ok_or_else(|| {
                            DbError::BadData("IncludesAll requires an array value.".to_string())
                        })?;
                        let ids = parse_uuid_list(arr)?;
                        if ids.is_empty() {
                            return Ok("TRUE".to_string());
                        }
                        let mut parts = Vec::with_capacity(ids.len());
                        for id in ids {
                            let sub = binder.next_alias("m2m");
                            let p = binder.push(SqlParam::Uuid(id));
                            parts.push(format!(
                                "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = {p})"
                            ));
                        }
                        return Ok(format!("({})", parts.join(" AND ")));
                    }
                    Some(ObjectType::IncludesAnyOfGroups) => {
                        // A related record of each group (`QueryUtil`, one
                        // `QueryHelper.anyOfEntitiesInManyToMany` per group): the groups
                        // ANDed, the ids of a group ORed, and an empty group matches nothing.
                        let groups = any_of_groups(map.get("value"))?;
                        let mut group_sql = Vec::with_capacity(groups.len());
                        for group in groups {
                            let ids = group
                                .iter()
                                .map(|id| validate_uuid(id))
                                .collect::<Result<Vec<_>, _>>()?;
                            if ids.is_empty() {
                                group_sql.push("FALSE".to_string());
                                continue;
                            }
                            let sub = binder.next_alias("m2m");
                            let p = binder.push(SqlParam::UuidArray(ids));
                            group_sql.push(format!(
                                "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = ANY({p}::uuid[]))"
                            ));
                        }
                        return Ok(format!("({})", group_sql.join(" AND ")));
                    }
                    _ => {
                        return Err(DbError::BadData(format!(
                            "Unsupported operator '{tag}' on many-to-many relation '{}'.",
                            rel.property_name
                        )));
                    }
                }
            }

            // Nested target table predicate via EXISTS (JOIN target)
            let target = relation_target(rel)?;
            let sub_jt = binder.next_alias("m2m");
            let sub_t = binder.next_alias("tgt");
            let q_target = quote_table_ident(target.table_name)?;
            let nested_branch = related_branch(table, (rel, opts), target, map, props);
            let nested_where = compile_single_branch_where(
                target,
                &sub_t,
                &nested_branch,
                props,
                WhereOptions {
                    in_nested_relation: true,
                    project: opts.project,
                    ..WhereOptions::default()
                },
                binder,
            )?;
            Ok(format!(
                "EXISTS (SELECT 1 FROM {q_jt} {sub_jt} INNER JOIN {q_target} {sub_t} ON {sub_t}.\"_id\" = {sub_jt}.{q_dst} WHERE {sub_jt}.{q_src} = {alias}.\"_id\" AND ({nested_where}))"
            ))
        }
        _ => Err(DbError::BadData(format!(
            "Invalid filter value on many-to-many relation '{}'.",
            rel.property_name
        ))),
    }
}

/// The related records a filter through `rel` matches: `filter`, held to those the caller sees
/// and reads what it compares on.
fn related_branch(
    table: &PgTableDescriptor,
    (rel, opts): (&PgRelationDescriptor, WhereOptions),
    target: &PgTableDescriptor,
    filter: &Map<String, Value>,
    props: &InteractionProps,
) -> ScopedQueryBranch {
    let top_level = !opts.in_nested_relation;
    let mut scope_predicates =
        crate::record_privacy::relation_conditions(table, rel.property_name, props, top_level);
    scope_predicates.extend(crate::related_columns::filter_conditions(
        target,
        filter,
        props,
        opts.project,
    ));
    if target.table_name == crate::pending_invitee_profiles::USER_TABLE_NAME
        && !crate::pending_invitee_profiles::sees_every_profile(props)
        && crate::pending_invitee_profiles::filter_targets_profile_columns(filter)
    {
        if let Some(reader) = crate::pending_invitee_profiles::profile_reader(props, None, None) {
            scope_predicates.push(ScopePredicate::NotPendingInvitee(reader));
        }
    }
    ScopedQueryBranch {
        query: filter.clone(),
        scope_predicates,
    }
}

pub(super) fn compile_owned_by(
    table: &PgTableDescriptor,
    alias: &str,
    map: &Map<String, Value>,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let entry = OwnerTableRegistry::get(table.table_name).ok_or_else(|| {
        DbError::BadData(format!(
            "Table '{}' does not support ownership filters.",
            table.table_name
        ))
    })?;
    let match_mode = map.get("match").and_then(Value::as_str).unwrap_or("AnyOf");
    let me = map.get("me").and_then(Value::as_bool).unwrap_or(false);
    let my_teams = map.get("myTeams").and_then(Value::as_bool).unwrap_or(false);

    let mut user_ids = match map.get("userIds") {
        Some(Value::Array(arr)) => parse_uuid_list(arr)?,
        Some(_) => {
            return Err(DbError::BadData(
                "OwnedBy.userIds must be an array of UUIDs.".to_string(),
            ))
        }
        None => Vec::new(),
    };
    let mut team_ids = match map.get("teamIds") {
        Some(Value::Array(arr)) => parse_uuid_list(arr)?,
        Some(_) => {
            return Err(DbError::BadData(
                "OwnedBy.teamIds must be an array of UUIDs.".to_string(),
            ))
        }
        None => Vec::new(),
    };

    if me {
        if let Some(uid_str) = &props.user_id {
            let uid = validate_uuid(uid_str)?;
            if !user_ids.contains(&uid) {
                user_ids.push(uid);
            }
        }
    }
    if my_teams {
        for tid_str in &props.user_team_ids {
            let tid = validate_uuid(tid_str)?;
            if !team_ids.contains(&tid) {
                team_ids.push(tid);
            }
        }
    }

    let q_ut = quote_ident(entry.owner_user_table)?;
    let q_tt = quote_ident(entry.owner_team_table)?;
    let q_fk = quote_ident(entry.fk_column)?;

    match match_mode {
        "AnyOwner" => {
            let su = binder.next_alias("ou");
            let st = binder.next_alias("ot");
            Ok(format!(
                "(EXISTS (SELECT 1 FROM {q_ut} {su} WHERE {su}.{q_fk} = {alias}.\"_id\" AND {su}.\"deletedAt\" IS NULL) OR EXISTS (SELECT 1 FROM {q_tt} {st} WHERE {st}.{q_fk} = {alias}.\"_id\" AND {st}.\"deletedAt\" IS NULL))"
            ))
        }
        "NoOwner" => {
            let su = binder.next_alias("ou");
            let st = binder.next_alias("ot");
            Ok(format!(
                "(NOT EXISTS (SELECT 1 FROM {q_ut} {su} WHERE {su}.{q_fk} = {alias}.\"_id\" AND {su}.\"deletedAt\" IS NULL) AND NOT EXISTS (SELECT 1 FROM {q_tt} {st} WHERE {st}.{q_fk} = {alias}.\"_id\" AND {st}.\"deletedAt\" IS NULL))"
            ))
        }
        "AnyOf" | "NoneOf" => {
            let mut branches = Vec::new();
            if !user_ids.is_empty() {
                let su = binder.next_alias("ou");
                let p = binder.push(SqlParam::UuidArray(user_ids));
                branches.push(format!(
                    "EXISTS (SELECT 1 FROM {q_ut} {su} WHERE {su}.{q_fk} = {alias}.\"_id\" AND {su}.\"deletedAt\" IS NULL AND {su}.\"userId\" = ANY({p}::uuid[]))"
                ));
            }
            if !team_ids.is_empty() {
                let st = binder.next_alias("ot");
                let p = binder.push(SqlParam::UuidArray(team_ids));
                branches.push(format!(
                    "EXISTS (SELECT 1 FROM {q_tt} {st} WHERE {st}.{q_fk} = {alias}.\"_id\" AND {st}.\"deletedAt\" IS NULL AND {st}.\"teamId\" = ANY({p}::uuid[]))"
                ));
            }
            if branches.is_empty() {
                return Ok(if match_mode == "NoneOf" {
                    "TRUE".to_string()
                } else {
                    "FALSE".to_string()
                });
            }
            let inner = format!("({})", branches.join(" OR "));
            if match_mode == "NoneOf" {
                Ok(format!("NOT {inner}"))
            } else {
                Ok(inner)
            }
        }
        other => Err(DbError::BadData(format!(
            "Unsupported OwnedBy match mode '{other}'. Expected AnyOf, NoneOf, AnyOwner, or NoOwner."
        ))),
    }
}

fn compile_linked_to(
    table: &PgTableDescriptor,
    alias: &str,
    map: &Map<String, Value>,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let match_mode = map.get("match").and_then(Value::as_str).unwrap_or("AnyOf");
    if !matches!(match_mode, "AnyOf" | "NoneOf") {
        return Err(DbError::BadData(format!(
            "Unsupported LinkedTo match mode '{match_mode}'. Expected AnyOf or NoneOf."
        )));
    }
    let relations = map
        .get("relations")
        .and_then(Value::as_object)
        .ok_or_else(|| DbError::BadData("LinkedTo requires a 'relations' object.".to_string()))?;

    let mut branches = Vec::new();
    for (rel_name, ids_val) in relations {
        let arr = ids_val.as_array().ok_or_else(|| {
            DbError::BadData(format!(
                "LinkedTo.relations.{rel_name} must be an array of UUIDs."
            ))
        })?;
        let ids = parse_uuid_list(arr)?;
        if ids.is_empty() {
            continue;
        }
        if let Some(link) = find_link_table_relation(table.table_name, rel_name) {
            let q_lt = quote_ident(link.link_table)?;
            let q_rec = quote_ident(link.record_column)?;
            let q_lnk = quote_ident(link.linked_column)?;
            let sub = binder.next_alias("lt");
            let p = binder.push(SqlParam::UuidArray(ids));
            branches.push(format!(
                "EXISTS (SELECT 1 FROM {q_lt} {sub} WHERE {sub}.{q_rec} = {alias}.\"_id\" AND {sub}.\"deletedAt\" IS NULL AND {sub}.{q_lnk} = ANY({p}::uuid[]))"
            ));
        } else if let Some(rel) = find_relation(table, rel_name) {
            if rel.relation_type == "many-to-many" {
                let jt = m2m_join_table(rel)?;
                let (src_fk, dst_fk) = join_table_columns(table, rel);
                let q_jt = quote_ident(jt)?;
                let q_src = quote_ident(&src_fk)?;
                let q_dst = quote_ident(&dst_fk)?;
                let sub = binder.next_alias("lt");
                let p = binder.push(SqlParam::UuidArray(ids));
                branches.push(format!(
                    "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = ANY({p}::uuid[]))"
                ));
            } else {
                let q_fk = quote_ident(m2o_join_column(rel)?)?;
                let p = binder.push(SqlParam::UuidArray(ids));
                branches.push(format!("{alias}.{q_fk} = ANY({p}::uuid[])"));
            }
        } else if let Some(col) = find_column(table, rel_name) {
            let q_col = quote_ident(col.name)?;
            let p = binder.push(SqlParam::UuidArray(ids));
            branches.push(format!("{alias}.{q_col} = ANY({p}::uuid[])"));
        } else {
            return Err(DbError::BadData(format!(
                "Unknown LinkedTo relation '{rel_name}' on '{}'.",
                table.table_name
            )));
        }
    }

    if branches.is_empty() {
        return Ok(if match_mode == "NoneOf" {
            "TRUE".to_string()
        } else {
            "FALSE".to_string()
        });
    }
    let combined = format!("({})", branches.join(" OR "));
    if match_mode == "NoneOf" {
        Ok(format!("NOT {combined}"))
    } else {
        Ok(combined)
    }
}

fn compile_filter_groups(
    table: &PgTableDescriptor,
    alias: &str,
    map: &Map<String, Value>,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let match_mode = map.get("match").and_then(Value::as_str).unwrap_or("AnyOf");
    if !matches!(match_mode, "AnyOf" | "NoneOf") {
        return Err(DbError::BadData(format!(
            "Unsupported FilterGroups match mode '{match_mode}'. Expected AnyOf or NoneOf."
        )));
    }
    let groups = map
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| DbError::BadData("FilterGroups requires a 'groups' array.".to_string()))?;
    if groups.is_empty() {
        return Ok(if match_mode == "NoneOf" {
            "TRUE".to_string()
        } else {
            "FALSE".to_string()
        });
    }

    let scalar_opts = WhereOptions {
        include_deleted: true,
        scalar_only: true,
        ..WhereOptions::default()
    };

    let mut group_frags = Vec::with_capacity(groups.len());
    for g in groups {
        let g_obj = g.as_object().ok_or_else(|| {
            DbError::BadData("Each group in FilterGroups must be an object.".to_string())
        })?;
        let branch = ScopedQueryBranch {
            query: g_obj.clone(),
            scope_predicates: Vec::new(),
        };
        let frag = compile_single_branch_where(table, alias, &branch, props, scalar_opts, binder)?;
        group_frags.push(format!("({frag})"));
    }

    let combined = format!("({})", group_frags.join(" OR "));
    if match_mode == "NoneOf" {
        Ok(format!("NOT {combined}"))
    } else {
        Ok(combined)
    }
}

fn compile_jsonb_object_filter(
    alias: &str,
    col: &PgColumnDescriptor,
    obj: &Map<String, Value>,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if obj.len() > MAX_JSON_QUERY_KEYS {
        return Err(DbError::BadData(format!(
            "JSON query on '{}' cannot filter more than {MAX_JSON_QUERY_KEYS} keys at once.",
            col.name
        )));
    }
    if obj.is_empty() {
        return Ok("TRUE".to_string());
    }
    let qcol = quote_ident(col.name)?;
    let col_ref = format!("{alias}.{qcol}");
    let mut parts = Vec::with_capacity(obj.len());

    for (raw_key, val) in obj {
        if raw_key.len() > MAX_JSON_QUERY_KEY_LENGTH {
            return Err(DbError::BadData(format!(
                "JSON query key length exceeds maximum of {MAX_JSON_QUERY_KEY_LENGTH} bytes."
            )));
        }
        let key_param = binder.push(SqlParam::Text(raw_key.clone()));
        let key_cast = format!("CAST({key_param} AS TEXT)");
        let as_text = format!("({col_ref} ->> {key_cast})");
        let as_json = format!("({col_ref} -> {key_cast})");
        let missing_or_null = format!(
            "({col_ref} IS NULL OR NOT ({col_ref} ? {key_cast}) OR jsonb_typeof({as_json}) = 'null' OR {as_text} = '')"
        );

        let frag = compile_jsonb_key_predicate(&as_text, &as_json, &missing_or_null, val, binder)?;
        parts.push(frag);
    }

    Ok(format!("({})", parts.join(" AND ")))
}

fn jsonb_scalar_or_array_eq(
    as_text: &str,
    as_json: &str,
    scalar: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let unwrapped = unwrap_typed_wire_scalar(scalar)?;
    let text_str = value_to_plain_string(&unwrapped)?;
    let p_text = binder.push(SqlParam::Text(text_str));
    let p_arr = binder.push(SqlParam::Json(Value::Array(vec![unwrapped])));
    Ok(format!(
        "({as_text} = {p_text} OR (jsonb_typeof({as_json}) = 'array' AND {as_json} @> CAST({p_arr} AS jsonb)))"
    ))
}

fn parse_jsonb_numeric_value(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok().filter(|x| x.is_finite())
            }
        }
        _ => None,
    }
}

fn compile_jsonb_ordering(
    as_text: &str,
    sql_op: &str,
    val: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let unwrapped = unwrap_typed_wire_scalar(val)?;
    if let Some(num) = parse_jsonb_numeric_value(&unwrapped) {
        let p_regex = binder.push(SqlParam::Text(NUMERIC_TEXT_SQL_REGEX.to_string()));
        let p_num = binder.push(SqlParam::F64(num));
        return Ok(format!(
            "((CASE WHEN {as_text} ~ {p_regex} THEN CAST({as_text} AS NUMERIC) ELSE NULL END) {sql_op} {p_num})"
        ));
    }
    let s = value_to_plain_string(&unwrapped)?;
    let p = binder.push(SqlParam::Text(s));
    Ok(format!("({as_text} {sql_op} {p})"))
}

fn compile_jsonb_key_predicate(
    as_text: &str,
    as_json: &str,
    missing_or_null: &str,
    val: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if val.is_null() {
        return Ok(missing_or_null.to_string());
    }
    if let Some(map) = val.as_object() {
        if let Some(tag) = map.get("_type").and_then(Value::as_str) {
            if let Some(op) = ObjectType::parse(tag) {
                match op {
                    ObjectType::IsNull => return Ok(missing_or_null.to_string()),
                    ObjectType::NotNull => return Ok(format!("NOT {missing_or_null}")),
                    ObjectType::EqualTo => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        return jsonb_scalar_or_array_eq(as_text, as_json, inner, binder);
                    }
                    ObjectType::EqualToOrNull => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        let eq = jsonb_scalar_or_array_eq(as_text, as_json, inner, binder)?;
                        return Ok(format!("({eq} OR {missing_or_null})"));
                    }
                    ObjectType::NotEqual | ObjectType::NotEqualOrNull => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        let eq = jsonb_scalar_or_array_eq(as_text, as_json, inner, binder)?;
                        return Ok(format!("({eq} IS NOT TRUE)"));
                    }
                    ObjectType::GreaterThan => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        return compile_jsonb_ordering(as_text, ">", inner, binder);
                    }
                    ObjectType::GreaterThanOrEqual => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        return compile_jsonb_ordering(as_text, ">=", inner, binder);
                    }
                    ObjectType::GreaterThanOrNull => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        let cmp = compile_jsonb_ordering(as_text, ">", inner, binder)?;
                        return Ok(format!("({cmp} OR {missing_or_null})"));
                    }
                    ObjectType::LessThan => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        return compile_jsonb_ordering(as_text, "<", inner, binder);
                    }
                    ObjectType::LessThanOrEqual => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        return compile_jsonb_ordering(as_text, "<=", inner, binder);
                    }
                    ObjectType::LessThanOrNull => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        let cmp = compile_jsonb_ordering(as_text, "<", inner, binder)?;
                        return Ok(format!("({cmp} OR {missing_or_null})"));
                    }
                    ObjectType::InBetween => {
                        let start = map.get("startValue").ok_or_else(|| {
                            DbError::BadData("InBetween requires startValue.".to_string())
                        })?;
                        let end = map.get("endValue").ok_or_else(|| {
                            DbError::BadData("InBetween requires endValue.".to_string())
                        })?;
                        let inc_end = map
                            .get("includesEnd")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let lo = compile_jsonb_ordering(as_text, ">=", start, binder)?;
                        let hi = compile_jsonb_ordering(
                            as_text,
                            if inc_end { "<=" } else { "<" },
                            end,
                            binder,
                        )?;
                        return Ok(format!("({lo} AND {hi})"));
                    }
                    ObjectType::Search
                    | ObjectType::StartsWith
                    | ObjectType::EndsWith
                    | ObjectType::NotContains => {
                        let raw = map.get("value").and_then(Value::as_str).unwrap_or("");
                        let escaped = escape_like_literal(raw);
                        let pattern = match op {
                            ObjectType::StartsWith => format!("{escaped}%"),
                            ObjectType::EndsWith => format!("%{escaped}"),
                            _ => format!("%{escaped}%"),
                        };
                        let p = binder.push(SqlParam::Text(pattern));
                        let elem = binder.next_alias("je");
                        let matched = format!(
                            "({as_text} ILIKE {p} ESCAPE '\\' OR (jsonb_typeof({as_json}) = 'array' AND EXISTS (SELECT 1 FROM jsonb_array_elements_text({as_json}) {elem}(v) WHERE {elem}.v ILIKE {p} ESCAPE '\\')))"
                        );
                        return if op == ObjectType::NotContains {
                            Ok(format!("({missing_or_null} OR NOT {matched})"))
                        } else {
                            Ok(matched)
                        };
                    }
                    ObjectType::Wildcard | ObjectType::NotWildcard => {
                        let globs = extract_wildcard_patterns(map)?;
                        if globs.is_empty() {
                            return Ok(if op == ObjectType::NotWildcard {
                                "TRUE".to_string()
                            } else {
                                "FALSE".to_string()
                            });
                        }
                        let mut parts = Vec::with_capacity(globs.len());
                        for g in globs {
                            let p = binder.push(SqlParam::Text(glob_to_like_pattern(&g)));
                            let elem = binder.next_alias("je");
                            parts.push(format!(
                                "({as_text} ILIKE {p} ESCAPE '\\' OR (jsonb_typeof({as_json}) = 'array' AND EXISTS (SELECT 1 FROM jsonb_array_elements_text({as_json}) {elem}(v) WHERE {elem}.v ILIKE {p} ESCAPE '\\')))"
                            ));
                        }
                        let matched = format!("({})", parts.join(" OR "));
                        return if op == ObjectType::NotWildcard {
                            Ok(format!("({missing_or_null} OR NOT {matched})"))
                        } else {
                            Ok(matched)
                        };
                    }
                    ObjectType::Includes
                    | ObjectType::IncludesNone
                    | ObjectType::IncludesNoneOrNull
                    | ObjectType::IncludesAll => {
                        let arr = map.get("value").and_then(Value::as_array).ok_or_else(|| {
                            DbError::BadData("Includes operator requires an array.".to_string())
                        })?;
                        if arr.len() > MAX_JSON_QUERY_VALUES_PER_KEY {
                            return Err(DbError::BadData(format!(
                                "JSON query key exceeds maximum of {MAX_JSON_QUERY_VALUES_PER_KEY} values."
                            )));
                        }
                        if arr.is_empty() {
                            return Ok("TRUE".to_string());
                        }
                        let mut eqs = Vec::with_capacity(arr.len());
                        for elem in arr {
                            eqs.push(jsonb_scalar_or_array_eq(as_text, as_json, elem, binder)?);
                        }
                        return match op {
                            ObjectType::Includes => Ok(format!("({})", eqs.join(" OR "))),
                            ObjectType::IncludesAll => Ok(format!("({})", eqs.join(" AND "))),
                            _ => Ok(format!("({missing_or_null} OR NOT ({}))", eqs.join(" OR "))),
                        };
                    }
                    _ => {}
                }
            }
        }
    }
    jsonb_scalar_or_array_eq(as_text, as_json, val, binder)
}

fn compile_scalar_column_filter(
    table_name: &str,
    alias: &str,
    col: &PgColumnDescriptor,
    val: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let col_ref = column_expr_sql(table_name, col.name, alias)?;
    compile_scalar_expr_filter(&col_ref, col, val, binder)
}

fn compile_scalar_expr_filter(
    col_ref: &str,
    col: &PgColumnDescriptor,
    val: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if val.is_null() {
        return Ok(format!("{col_ref} IS NULL"));
    }

    if let Some(map) = val.as_object() {
        if let Some(tag) = map.get("_type").and_then(Value::as_str) {
            if let Some(op) = ObjectType::parse(tag) {
                match op {
                    ObjectType::IsNull => return Ok(format!("{col_ref} IS NULL")),
                    ObjectType::NotNull => return Ok(format!("{col_ref} IS NOT NULL")),
                    ObjectType::EqualTo => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        if inner.is_null() {
                            return Ok(format!("{col_ref} IS NULL"));
                        }
                        let p = bind_column_value(col, inner, binder)?;
                        return Ok(format!("{col_ref} = {p}"));
                    }
                    ObjectType::EqualToOrNull => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        if inner.is_null() {
                            return Ok(format!("{col_ref} IS NULL"));
                        }
                        let p = bind_column_value(col, inner, binder)?;
                        return Ok(format!("({col_ref} = {p} OR {col_ref} IS NULL)"));
                    }
                    ObjectType::NotEqual => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        if inner.is_null() {
                            return Ok(format!("{col_ref} IS NOT NULL"));
                        }
                        let p = bind_column_value(col, inner, binder)?;
                        return Ok(format!("{col_ref} <> {p}"));
                    }
                    ObjectType::NotEqualOrNull => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        let p = bind_column_value(col, inner, binder)?;
                        return Ok(format!("({col_ref} <> {p} OR {col_ref} IS NULL)"));
                    }
                    ObjectType::GreaterThan => {
                        let p = bind_column_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("{col_ref} > {p}"));
                    }
                    ObjectType::GreaterThanOrEqual => {
                        let p = bind_column_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("{col_ref} >= {p}"));
                    }
                    ObjectType::GreaterThanOrNull => {
                        let p = bind_column_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("({col_ref} > {p} OR {col_ref} IS NULL)"));
                    }
                    ObjectType::LessThan => {
                        let p = bind_column_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("{col_ref} < {p}"));
                    }
                    ObjectType::LessThanOrEqual => {
                        let p = bind_column_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("{col_ref} <= {p}"));
                    }
                    ObjectType::LessThanOrNull => {
                        let p = bind_column_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("({col_ref} < {p} OR {col_ref} IS NULL)"));
                    }
                    ObjectType::InBetween => {
                        let start = map.get("startValue").ok_or_else(|| {
                            DbError::BadData("InBetween requires startValue.".to_string())
                        })?;
                        let end = map.get("endValue").ok_or_else(|| {
                            DbError::BadData("InBetween requires endValue.".to_string())
                        })?;
                        let includes_end = map
                            .get("includesEnd")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let p_start = bind_column_value(col, start, binder)?;
                        let p_end = bind_column_value(col, end, binder)?;
                        let end_op = if includes_end { "<=" } else { "<" };
                        return Ok(format!(
                            "({col_ref} >= {p_start} AND {col_ref} {end_op} {p_end})"
                        ));
                    }
                    ObjectType::Search => {
                        let raw = map.get("value").and_then(Value::as_str).unwrap_or("");
                        let p =
                            binder.push(SqlParam::Text(format!("%{}%", escape_like_literal(raw))));
                        return Ok(format!("CAST({col_ref} AS TEXT) ILIKE {p} ESCAPE '\\'"));
                    }
                    ObjectType::StartsWith => {
                        let raw = map.get("value").and_then(Value::as_str).unwrap_or("");
                        let p =
                            binder.push(SqlParam::Text(format!("{}%", escape_like_literal(raw))));
                        return Ok(format!("CAST({col_ref} AS TEXT) ILIKE {p} ESCAPE '\\'"));
                    }
                    ObjectType::EndsWith => {
                        let raw = map.get("value").and_then(Value::as_str).unwrap_or("");
                        let p =
                            binder.push(SqlParam::Text(format!("%{}", escape_like_literal(raw))));
                        return Ok(format!("CAST({col_ref} AS TEXT) ILIKE {p} ESCAPE '\\'"));
                    }
                    ObjectType::NotContains => {
                        let raw = map.get("value").and_then(Value::as_str).unwrap_or("");
                        let p =
                            binder.push(SqlParam::Text(format!("%{}%", escape_like_literal(raw))));
                        return Ok(format!(
                            "({col_ref} IS NULL OR CAST({col_ref} AS TEXT) NOT ILIKE {p} ESCAPE '\\')"
                        ));
                    }
                    ObjectType::Wildcard => {
                        let globs = extract_wildcard_patterns(map)?;
                        if globs.is_empty() {
                            return Ok("FALSE".to_string());
                        }
                        let mut parts = Vec::with_capacity(globs.len());
                        for g in globs {
                            let p = binder.push(SqlParam::Text(glob_to_like_pattern(&g)));
                            parts.push(format!("CAST({col_ref} AS TEXT) ILIKE {p} ESCAPE '\\'"));
                        }
                        return Ok(format!("({})", parts.join(" OR ")));
                    }
                    ObjectType::NotWildcard => {
                        let globs = extract_wildcard_patterns(map)?;
                        if globs.is_empty() {
                            return Ok("TRUE".to_string());
                        }
                        let mut parts = Vec::with_capacity(globs.len());
                        for g in globs {
                            let p = binder.push(SqlParam::Text(glob_to_like_pattern(&g)));
                            parts
                                .push(format!("CAST({col_ref} AS TEXT) NOT ILIKE {p} ESCAPE '\\'"));
                        }
                        return Ok(format!("({col_ref} IS NULL OR ({}))", parts.join(" AND ")));
                    }
                    ObjectType::Includes
                    | ObjectType::IncludesNone
                    | ObjectType::IncludesNoneOrNull => {
                        let arr = map.get("value").and_then(Value::as_array).ok_or_else(|| {
                            DbError::BadData(format!("{tag} requires an array value."))
                        })?;
                        if arr.is_empty() {
                            return Ok(if op == ObjectType::Includes {
                                "FALSE".to_string()
                            } else {
                                "TRUE".to_string()
                            });
                        }
                        let array_expr = bind_column_array(col, arr, binder)?;
                        return match op {
                            ObjectType::Includes => Ok(format!("{col_ref} = ANY({array_expr})")),
                            ObjectType::IncludesNone => Ok(format!(
                                "({col_ref} IS NOT NULL AND NOT ({col_ref} = ANY({array_expr})))"
                            )),
                            _ => Ok(format!(
                                "({col_ref} IS NULL OR NOT ({col_ref} = ANY({array_expr})))"
                            )),
                        };
                    }
                    ObjectType::IncludesAll => {
                        let arr = map.get("value").and_then(Value::as_array).ok_or_else(|| {
                            DbError::BadData("IncludesAll requires an array value.".to_string())
                        })?;
                        if arr.is_empty() {
                            return Ok("TRUE".to_string());
                        }
                        let mut parts = Vec::with_capacity(arr.len());
                        for item in arr {
                            let p = bind_column_value(col, item, binder)?;
                            parts.push(format!("{col_ref} = {p}"));
                        }
                        return Ok(format!("({})", parts.join(" AND ")));
                    }
                    ObjectType::IncludesAnyOfGroups => {
                        // Node reads the groups first, then refuses them on anything but a
                        // many-to-many relation (`QueryUtil`).
                        any_of_groups(map.get("value"))?;
                        return Err(DbError::BadData(
                            "IncludesAnyOfGroups requires a many-to-many entity relation."
                                .to_string(),
                        ));
                    }
                    ObjectType::OnWatchlist | ObjectType::NotOnWatchlist => {
                        return Err(DbError::BadData(
                            "A watchlist is matched only in a search of security events."
                                .to_string(),
                        ));
                    }
                    // Typed wire scalar wrappers (ObjectID, Name, Email, DateTime, Port, etc.) fall through to equality!
                    _ => {}
                }
            }
        }
    }

    let p = bind_column_value(col, val, binder)?;
    Ok(format!("{col_ref} = {p}"))
}

fn extract_wildcard_patterns(map: &Map<String, Value>) -> Result<Vec<String>, DbError> {
    let globs = match map.get("value") {
        Some(Value::String(single)) => vec![single.clone()],
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or_else(|| {
                    DbError::BadData("Wildcard patterns must be strings.".to_string())
                })?;
                out.push(s.to_string());
            }
            out
        }
        _ => {
            return Err(DbError::BadData(
                "Wildcard filter requires a string or array of strings.".to_string(),
            ))
        }
    };
    if globs.len() > MAX_WILDCARD_PATTERNS {
        return Err(DbError::BadData(format!(
            "A wildcard filter can hold at most {MAX_WILDCARD_PATTERNS} patterns. Filter by fewer at once."
        )));
    }
    Ok(globs)
}

/// The groups of an `IncludesAnyOfGroups` filter, as Node's operator reads them: between 1 and 32
/// groups of at most 1000 ids, 10000 in all, each id nonempty text of at most 256 characters,
/// and an id a group repeats read once.
fn any_of_groups(value: Option<&Value>) -> Result<Vec<Vec<String>>, DbError> {
    let refuse = |message: &str| DbError::BadData(message.to_string());
    let groups = value
        .and_then(Value::as_array)
        .filter(|groups| !groups.is_empty() && groups.len() <= MAX_ANY_OF_GROUPS)
        .ok_or_else(|| refuse("IncludesAnyOfGroups requires between 1 and 32 groups."))?;
    let mut total = 0usize;
    let mut read = Vec::with_capacity(groups.len());
    for group in groups {
        let ids = group
            .as_array()
            .filter(|ids| ids.len() <= MAX_ANY_OF_GROUP_IDS)
            .ok_or_else(|| refuse("IncludesAnyOfGroups requires arrays of at most 1000 ids."))?;
        total += ids.len();
        let mut seen: HashSet<&str> = HashSet::with_capacity(ids.len());
        let mut unique = Vec::with_capacity(ids.len());
        for id in ids {
            let text = id
                .as_str()
                .filter(|text| {
                    !text.is_empty() && text.encode_utf16().count() <= MAX_ANY_OF_GROUP_ID_LENGTH
                })
                .ok_or_else(|| {
                    refuse(
                        "IncludesAnyOfGroups ids must be nonempty strings of at most 256 characters.",
                    )
                })?;
            if seen.insert(text) {
                unique.push(text.to_string());
            }
        }
        read.push(unique);
    }
    if total > MAX_ANY_OF_GROUPS_IDS {
        return Err(refuse(
            "IncludesAnyOfGroups supports at most 10000 ids in total.",
        ));
    }
    Ok(read)
}

/// The most groups an `IncludesAnyOfGroups` filter holds.
const MAX_ANY_OF_GROUPS: usize = 32;
/// The most ids one of its groups holds.
const MAX_ANY_OF_GROUP_IDS: usize = 1000;
/// The most ids it holds in all.
const MAX_ANY_OF_GROUPS_IDS: usize = 10_000;
/// The longest text one of its ids may be.
const MAX_ANY_OF_GROUP_ID_LENGTH: usize = 256;

pub(super) fn parse_uuid_list(items: &[Value]) -> Result<Vec<Uuid>, DbError> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(extract_uuid(item)?);
    }
    Ok(out)
}
