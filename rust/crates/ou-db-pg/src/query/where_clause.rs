//! WHERE clause, relation filter, and scalar column filter SQL compilation.

use super::json_columns::{compile_json_keys, keys_asked, text_of};
use super::no_such_field::filter_refusal;
use super::scope_predicate::{is_of_its_project, ExistsStyle, OwnedRecord, ScopePredicate};
use super::*;
use crate::id_values::invalid_id_in_query;
use crate::metadata::{
    find_column, find_link_table_relation, find_relation, join_table_columns, target_table_of,
    OwnerTableRegistry,
};
use crate::props::{DbError, InteractionProps};
use crate::typed_columns::compared_as_stored;
use ou_schema_ir::{
    PgColumnDescriptor, PgIndexDescriptor, PgRelationDescriptor, PgTableDescriptor,
};
use ou_wire::{
    read_filter_groups, LinkedToFilter, ListMatch, ObjectType, OwnedByFilter, OwnersMatch,
    FILTER_GROUPS_QUERY_KEY, LINKED_TO_QUERY_KEY, OWNED_BY_QUERY_KEY,
};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// One scoped query branch (single tenant, or one project inside a multi-tenant ORed read).
#[derive(Debug, Clone, PartialEq)]
pub struct ScopedQueryBranch {
    /// Sanitized query map for this branch.
    pub query: Map<String, Value>,
    /// RBAC scope predicates ANDed onto this branch.
    pub scope_predicates: Vec<ScopePredicate>,
}

/// Maximum nesting depth of related-record filter objects (`{ a: { b: { c: ... } } }`).
pub(crate) const MAX_FILTER_RELATION_DEPTH: usize = 3;

/// Refusal of a group of filters that holds groups, or stands in a filter through a relation.
pub(crate) const NESTED_FILTER_GROUPS: &str =
    "FilterGroups cannot be nested inside another FilterGroups or relation filter.";

/// Maximum total nested relation `EXISTS` subqueries per branch of a compiled `WHERE` clause.
const MAX_FILTER_RELATION_SUBQUERIES: usize = 64;

/// Options governing `WHERE` compilation.
#[derive(Debug, Clone, Copy, Default)]
pub struct WhereOptions<'a> {
    /// When `false` (default), appends `alias."deletedAt" IS NULL` if the table has `deletedAt`.
    pub include_deleted: bool,
    /// Internal guard forbidding `MultiSearch` inside nested relation filters.
    pub in_nested_relation: bool,
    /// Current nesting depth of relation `EXISTS` filters (0 at top level).
    pub relation_depth: usize,
    /// Internal guard restricting `FilterGroups` to scalar-only filters.
    pub scalar_only: bool,
    /// In a read across projects, the caller in that of the branch: their grants there say which
    /// related records a filter through a relation may compare
    /// (`related_columns::filter_conditions`).
    pub in_project: Option<&'a InteractionProps>,
}

impl WhereOptions<'_> {
    /// In a read across projects, that of the branch.
    fn project(&self) -> Option<Uuid> {
        let project = self.in_project?.tenant_id.as_deref()?;
        Uuid::parse_str(project).ok()
    }
}

/// Rejects any bound WHERE parameter that contains a `U+0000` byte with `400 BadData` (#21751).
fn reject_nul_in_bound_filters(params: &[SqlParam]) -> Result<(), DbError> {
    for param in params {
        let has_nul = match param {
            SqlParam::Text(text) => text.contains('\0'),
            SqlParam::TextArray(items) => items.iter().any(|text| text.contains('\0')),
            SqlParam::Json(value) => ou_wire::contains_nul(value),
            SqlParam::JsonArray(values) => values.iter().any(ou_wire::contains_nul),
            _ => false,
        };
        if has_nul {
            return Err(DbError::BadData(
                "Query filter values cannot contain a null byte.".to_string(),
            ));
        }
    }
    Ok(())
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
    let start = binder.params().len();
    let mut across_projects = props.is_multi_tenant_request.then(|| props.clone());
    let mut compiled = Vec::with_capacity(branches.len());
    for branch in branches {
        let project = table
            .tenant_column
            .and_then(|column| branch.query.get(column))
            .and_then(|project| extract_uuid(project).ok());
        let in_project = across_projects.as_mut().zip(project);
        let opts = WhereOptions {
            include_deleted,
            in_project: in_project.map(|(caller, project)| {
                caller.pin_to_tenant(&project.to_string(), props);
                &*caller
            }),
            ..WhereOptions::default()
        };
        if branches.len() > 1 {
            binder.start_project_part(branches.len());
        }
        compiled.push(compile_single_branch_where(
            table, alias, branch, props, opts, None, binder,
        )?);
    }
    let sql = match compiled.as_slice() {
        [only] => only.clone(),
        several => format!("(({}))", several.join(") OR (")),
    };
    reject_nul_in_bound_filters(&binder.params()[start..])?;
    Ok(sql)
}

/// How a filter through a relation comes to the row it is compared with.
struct Reached<'a> {
    /// What the row that names it meets, as SQL: empty where that was asked already, and `None`
    /// where the one who asks is held to nothing.
    from: Option<&'a str>,
    /// How the two are linked, as SQL: empty where the row is compared before it is known what
    /// names it.
    link: &'a str,
    /// That they are of one project, as SQL.
    in_project: Option<String>,
}

/// The condition on `alias` of one branch.
///
/// What a caller sent is compared with no row but those they reach: how long it takes would tell
/// what the row holds. PostgreSQL evaluates the parts of an `AND` in the order that it finds
/// cheapest, so only a `CASE` keeps the caller's conditions behind the server's own. It also keeps
/// them from any index. So those that an index answers stay parts of the `AND`, as far as they say
/// nothing about somebody else's row ([`is_for_an_index`]) and name no single one
/// ([`names_a_record`]).
fn compile_single_branch_where(
    table: &PgTableDescriptor,
    alias: &str,
    branch: &ScopedQueryBranch,
    props: &InteractionProps,
    opts: WhereOptions,
    reached: Option<Reached<'_>>,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let mut held = Vec::new();
    if !opts.include_deleted && find_column(table, "deletedAt").is_some() {
        held.push(format!("{alias}.\"deletedAt\" IS NULL"));
    }

    let retired = sanitize_retired_query(table, &branch.query);
    if retired.matches_nothing {
        return Ok("FALSE".to_string());
    }
    let query = &retired.query;
    if !opts.scalar_only {
        let project = table.tenant_column.and_then(|column| query.get(column));
        binder.hold_to_project(alias, project.and_then(|id| extract_uuid(id).ok()));
    }

    let is_related = reached.is_some();
    let (link, from) = match reached {
        Some(reached) => {
            held.extend(reached.in_project);
            (reached.link, reached.from)
        }
        None => ("", None),
    };
    let is_held = !opts.scalar_only
        && (from.is_some()
            || !branch.scope_predicates.is_empty()
            || query
                .iter()
                .any(|(key, val)| is_pin(table, key, val, props)));
    let named = names_a_record(
        table,
        query,
        from.is_some() || !branch.scope_predicates.is_empty(),
    );

    // The project that a filter asks of a related record is the caller's own condition.
    let is_own_project = |key: &str| from.is_some() && table.tenant_column == Some(key);

    // Of what the caller asks: what an index answers, what is only compared, and what goes
    // through a relation.
    let (mut found, mut compared, mut through) = (Vec::new(), Vec::new(), Vec::new());
    let (mut length, mut project_at) = (0, None);
    for (key, val) in query {
        if is_through_relation(table, key, val) && !opts.scalar_only {
            if is_held {
                through.push((key, val));
            } else {
                let asked =
                    compile_field_predicate(table, alias, key, val, props, opts, None, binder)?;
                found.push(asked);
            }
            continue;
        }
        let asked = compile_field_predicate(table, alias, key, val, props, opts, None, binder)?;
        length += asked.len();
        let is_settled = asked == "TRUE" || asked == "FALSE";
        if is_held && is_pin(table, key, val, props) && !is_own_project(key) {
            if table.tenant_column == Some(key) {
                project_at = Some(held.len());
            }
            held.push(asked);
        } else if !is_held
            || is_settled
            || named.is_none_or(|named| named == key)
                && is_for_an_index(table, key, val, props, binder.reads_several_projects())
        {
            found.push(asked);
        } else {
            compared.push(asked);
        }
    }
    if !opts.scalar_only {
        binder.reserve_conditions(length)?;
    }

    // What is true of every row that the rest is compared with. What a scope asks of the record that
    // all of the rows name, as the incident of its notes, it asks once: nothing of the row is left
    // in it then.
    let (mut scope_of_each, mut reads_labels) = (Vec::new(), false);
    if !compared.is_empty() || !through.is_empty() {
        for pred in &branch.scope_predicates {
            let mut asked = pred.compile_with(alias, binder, ExistsStyle::OfEachRow)?;
            let mut held_to = Vec::new();
            for (is, column, id) in found.iter().filter_map(|asked| one_value(asked)) {
                if asked.contains(column) {
                    asked = asked.replace(column, id);
                    held_to.push(is);
                }
            }
            reads_labels |= pred.reads_labels() && asked.contains(&format!("{alias}."));
            held_to.push(&asked);
            scope_of_each.push(held_to.join(" AND "));
        }
    }
    let reach = [from.unwrap_or_default(), link]
        .into_iter()
        .filter(|asked| !asked.is_empty())
        .chain(held.iter().chain(&scope_of_each).map(String::as_str))
        .collect::<Vec<_>>()
        .join(" AND ");
    let asks_each_row = !branch.scope_predicates.is_empty();
    let across = binder.reads_several_projects();
    let mut joined = Vec::new();
    for (key, val) in through {
        let is_joined = !(asks_each_row && only_compares_linked(table, key, val, props, across))
            && binder.joins_related();
        let from = Some(if is_joined { reach.as_str() } else { "" });
        let asked = compile_field_predicate(table, alias, key, val, props, opts, from, binder)?;
        if is_joined {
            joined.push(asked);
        } else {
            compared.push(asked);
        }
    }

    // The `CASE` below asks the scope of each row. Without one, and where PostgreSQL may find the
    // rows by it, the scope is a part of the `AND` too.
    let mut clauses = held;
    clauses.append(&mut found);
    for pred in &branch.scope_predicates {
        if compared.is_empty() || pred.finds_rows() {
            clauses.push(pred.compile(alias, binder)?);
        }
    }
    clauses.append(&mut joined);
    if !compared.is_empty() {
        let compared = compared.join(" AND ");
        // PostgreSQL takes a bare `CASE` for half of the rows. It would read the records of all
        // projects in the order of the list then, and expect the page to be full after a few. One
        // of two values of an expression it takes for one row in a hundred, as it does a text that
        // is looked for in two columns. Of labels, and of a related record, it would look up each
        // instead of reading them once, so there it is told of the half.
        clauses.push(if link.is_empty() && !reads_labels {
            format!("(CASE WHEN {reach} THEN (CASE WHEN {compared} THEN 1 END) END) IN (1, 2)")
        } else {
            format!("CASE WHEN {reach} THEN ({compared}) ELSE FALSE END")
        });
        if !is_related && binder.note_compared(alias) {
            // PostgreSQL leaves out of an order what is equal to a constant.
            if let Some(asked) = project_at.and_then(|at| clauses.get_mut(at)) {
                if let Some((column, id)) = asked.split_once(" = ") {
                    *asked = format!("{column} = ANY(ARRAY[{id}])");
                }
            }
        }
    }
    if !opts.scalar_only {
        binder.hold_to_project(alias, None);
    }
    if clauses.is_empty() {
        Ok("TRUE".to_string())
    } else {
        Ok(clauses.join(" AND "))
    }
}

/// The condition `asked`, its column and its value, if it holds one column to one value.
fn one_value(asked: &str) -> Option<(&str, &str, &str)> {
    let (column, value) = asked.split_once(" = ")?;
    let number = value.strip_prefix('$')?;
    let is_one = number.bytes().all(|digit| digit.is_ascii_digit());
    (is_one && !column.contains([' ', '('])).then_some((asked, column, value))
}

/// Whether the filter `val` of `key` goes through a relation to the related record's own columns.
fn is_through_relation(table: &PgTableDescriptor, key: &str, val: &Value) -> bool {
    val.as_object()
        .is_some_and(|map| map.get("_type").and_then(Value::as_str).is_none())
        && find_relation(table, key).is_some()
}

/// Whether the filter `val` of `key` only compares the records that a table links a row to, as
/// incidents by the name of their monitor, and no index finds any of them. PostgreSQL may read the
/// links of all projects for that where it has to ask who may read a row. So there it looks up
/// those of each row that is left.
fn only_compares_linked(
    table: &PgTableDescriptor,
    key: &str,
    val: &Value,
    props: &InteractionProps,
    across: bool,
) -> bool {
    let relation = find_relation(table, key).filter(|rel| rel.relation_type != "many-to-one");
    let target = relation.and_then(|relation| relation_target(relation).ok());
    let (Some(target), Some(asked)) = (target, val.as_object()) else {
        return false;
    };
    !asked.is_empty()
        && asked.iter().all(|(key, val)| {
            !is_through_relation(target, key, val)
                && !is_for_an_index(target, key, val, props, across)
        })
}

/// Whether the filter `val` of `key` holds the rows to a project, or to those of the person who
/// asks.
fn is_pin(table: &PgTableDescriptor, key: &str, val: &Value, props: &InteractionProps) -> bool {
    if table.tenant_column == Some(key) {
        return true;
    }
    let person = props.user_id.as_deref();
    let person = person.and_then(|id| Uuid::parse_str(id.trim()).ok());
    person.is_some()
        && find_column(table, key).is_some_and(|column| column.sql_type == "uuid")
        && extract_uuid(val).ok() == person
}

/// The filter of `query` that names one record, which the caller may know to be there: by its ID;
/// and where more than its project decides whether they read it, as its labels or its owners, also
/// as all between two IDs, by the number it has in its project, or by the private record that it is
/// a part of. What else is asked of that record is compared once it is theirs: an index that found
/// it by a severity or a time would tell that it has it. All records from an ID on are many, which
/// such an index has to find.
fn names_a_record<'q>(
    table: &PgTableDescriptor,
    query: &'q Map<String, Value>,
    is_looked_up: bool,
) -> Option<&'q str> {
    let named_by = |column: &str, how: &[Asked]| {
        let mut asked = query.iter().filter(|(key, val)| {
            let relation = find_relation(table, key);
            let of = relation.map_or(Some(key.as_str()), |relation| relation.join_column);
            of == Some(column) && !is_through_relation(table, key, val)
        });
        let named = asked.find(|(_, val)| how.contains(&asks_for(val)));
        named.map(|(key, _)| key.as_str())
    };
    let by_id = named_by("_id", &[Asked::Values]);
    if by_id.is_some() || !is_looked_up {
        return by_id;
    }
    let number = || {
        let mut numbers = table
            .columns()
            .iter()
            .filter(|column| is_number_in_project(table, column));
        numbers.find_map(|column| named_by(column.name, &[Asked::Values, Asked::Between]))
    };
    let parent = || {
        let records = crate::record_privacy::private_record_columns(table.table_name);
        let mut records = records.into_iter().filter(|record| !record.is_record);
        records.find_map(|record| named_by(record.column, &[Asked::Values]))
    };
    named_by("_id", &[Asked::Between])
        .or_else(number)
        .or_else(parent)
}

/// Whether `column` holds the number that a record of `table` has in its project, as `INC-7`.
fn is_number_in_project(table: &PgTableDescriptor, column: &PgColumnDescriptor) -> bool {
    column.sql_type == "integer"
        && (find_column(table, &format!("{}WithPrefix", column.name)).is_some()
            || (table.table_name, column.name) == ("AIRun", "taskNumber"))
}

/// What a filter asks of a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// Whether it holds anything.
    Any,
    /// One value, or one of several.
    Values,
    /// The values between two.
    Between,
    /// Those on one side of one.
    Range,
    /// Anything else, which no index answers.
    Other,
}

fn asks_for(val: &Value) -> Asked {
    let tag = val.get("_type").and_then(Value::as_str);
    match tag.and_then(ObjectType::parse) {
        Some(ObjectType::IsNull | ObjectType::NotNull) => Asked::Any,
        Some(
            ObjectType::GreaterThan
            | ObjectType::GreaterThanOrEqual
            | ObjectType::GreaterThanOrNull
            | ObjectType::LessThan
            | ObjectType::LessThanOrEqual
            | ObjectType::LessThanOrNull,
        ) => Asked::Range,
        Some(ObjectType::InBetween) => Asked::Between,
        Some(
            ObjectType::NotEqual
            | ObjectType::NotEqualOrNull
            | ObjectType::Search
            | ObjectType::StartsWith
            | ObjectType::EndsWith
            | ObjectType::NotContains
            | ObjectType::Wildcard
            | ObjectType::NotWildcard
            | ObjectType::MultiSearch
            | ObjectType::FilterGroups
            | ObjectType::IncludesAll
            | ObjectType::IncludesNone
            | ObjectType::IncludesNoneOrNull,
        ) => Asked::Other,
        // A value with a type of its own, as an ID or a time, is a value.
        _ => Asked::Values,
    }
}

/// The texts that tell no more than a number, and why:
///
/// - the fingerprint of an exception is a hash of its project, its service and what it says, so
///   nobody finds the one of another project by it;
/// - the health of a Kubernetes resource is `critical` or `warning`, which OneUptime writes. The
///   model does not hold the two.
const TEXTS_THAT_TELL_NOTHING: [(&str, &str); 2] = [
    ("TelemetryException", "fingerprint"),
    ("KubernetesResource", "healthSeverity"),
];

/// Whether the filter `val` of `key` is left to an index, of which PostgreSQL may read entries of
/// other projects too. They say how many rows hold an ID, a number, a time, a switch or a status.
/// A text or a person says more, so an index answers those within a project alone, but for OneUptime
/// itself.
/// What a read `across` projects asks of them all is looked up once for all, and never within one.
fn is_for_an_index(
    table: &PgTableDescriptor,
    key: &str,
    val: &Value,
    props: &InteractionProps,
    across: bool,
) -> bool {
    let relation = find_relation(table, key);
    let column = match relation {
        Some(relation) => relation.join_column,
        None => Some(key),
    };
    let Some(column) = column.and_then(|column| find_column(table, column)) else {
        // Records linked to others by their IDs are joins; a search in several columns and groups
        // of filters are neither.
        return relation.is_some() || [OWNED_BY_QUERY_KEY, LINKED_TO_QUERY_KEY].contains(&key);
    };
    let is_text = matches!(column.sql_type, "varchar" | "text");
    // An index may tell whether it holds anything, and never what.
    let is_json = column.sql_type == "jsonb";
    let names_a_person = || {
        table.relations().iter().any(|relation| {
            relation.join_column == Some(column.name) && relation.target_table == "User"
        })
    };
    // One of the words of a list, as a status, tells no more than a number.
    let is_free_text = is_text
        && column.values_it_takes().is_empty()
        && !TEXTS_THAT_TELL_NOTHING.contains(&(table.table_name, column.name));
    let within_project =
        !props.is_root && !props.is_master_admin && (is_free_text || names_a_person());
    if within_project && across {
        return false;
    }
    match asks_for(val) {
        Asked::Any => is_indexed(table, column, within_project),
        Asked::Values => !is_json && is_indexed(table, column, within_project),
        Asked::Between | Asked::Range => {
            !is_text && !is_json && is_indexed(table, column, within_project)
        }
        Asked::Other => false,
    }
}

/// Whether an index of `table` holds `column`, or the rows with some value of it. With
/// `within_project` each of them has to hold their project too, as PostgreSQL may take any.
fn is_indexed(
    table: &PgTableDescriptor,
    column: &PgColumnDescriptor,
    within_project: bool,
) -> bool {
    if column.primary || column.unique {
        return column.primary || !within_project;
    }
    let quoted = format!("\"{}\"", column.name);
    let mut holding = table.indexes().iter().filter(|index| {
        index.columns().contains(&column.name)
            || index
                .where_clause
                .is_some_and(|rows| rows.contains(&quoted))
    });
    let holds_project = |index: &PgIndexDescriptor| {
        !within_project
            || table
                .tenant_column
                .is_some_and(|project| index.columns().contains(&project))
    };
    holding.next().is_some_and(holds_project) && holding.all(holds_project)
}

/// The filter `val` of `key`. One that goes through a relation compares its values with records
/// reached from a row that meets `reach` alone ([`Reached::from`]).
#[allow(clippy::too_many_arguments)]
fn compile_field_predicate(
    table: &PgTableDescriptor,
    alias: &str,
    key: &str,
    val: &Value,
    props: &InteractionProps,
    opts: WhereOptions,
    reach: Option<&str>,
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
                let reader = opts.in_project.unwrap_or(props);
                return compile_owned_by(table, alias, map, (props, reader), binder);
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
                    return Err(DbError::BadData(NESTED_FILTER_GROUPS.to_string()));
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
        return compile_held_relation_filter(table, alias, (rel, opts), val, props, reach, binder);
    }

    // 3. Scalar / JSONB column filters
    let col = find_column(table, key)
        .ok_or_else(|| filter_refusal(table, key, opts.in_nested_relation))?;
    let val = &*compared_as_stored(table.table_name, col, val);

    if col.sql_type == "jsonb" {
        if let Some(keys) = keys_asked(val) {
            let column = format!("{alias}.{}", quote_ident(col.name)?);
            return compile_json_keys(&column, &keys, binder);
        }
    }

    if opts.in_nested_relation
        && table.table_name == crate::pending_invitee_profiles::USER_TABLE_NAME
        && col.name == crate::pending_invitee_profiles::ADDRESS_COLUMN
        && !val.is_null()
        && !crate::pending_invitee_profiles::sees_every_profile(props)
    {
        let project = opts.project();
        if let Some(reader) = crate::pending_invitee_profiles::profile_reader(props, project, None)
        {
            let preferred_project_id =
                crate::pending_invitee_profiles::reader_project_id(props, project, None);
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

const MAX_MULTI_SEARCH_FIELDS: usize = 32;

/// How many times what a column is computed from is read, at most.
const READS_OF_A_COMPUTED_COLUMN: usize = 4;

fn compile_multi_search(
    table: &PgTableDescriptor,
    alias: &str,
    map: &Map<String, Value>,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let term = searched_text(map)?;
    let fields = map
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| DbError::BadData("MultiSearch requires a 'fields' array.".to_string()))?;
    if fields.is_empty() {
        return Err(DbError::BadData(
            "MultiSearch requires at least one field.".to_string(),
        ));
    }
    if fields.len() > MAX_MULTI_SEARCH_FIELDS {
        return Err(DbError::BadData(format!(
            "MultiSearch cannot specify more than {MAX_MULTI_SEARCH_FIELDS} fields."
        )));
    }
    let mut seen: HashSet<&str> = HashSet::with_capacity(fields.len());
    let mut searched = Vec::with_capacity(fields.len());
    for f in fields {
        let name = f.as_str().ok_or_else(|| {
            DbError::BadData("MultiSearch field name must be string.".to_string())
        })?;
        let col = find_column(table, name).ok_or_else(|| filter_refusal(table, name, false))?;
        if seen.insert(col.name) {
            searched.push(column_expr_sql(table.table_name, col.name, alias)?);
        }
    }
    let like_val = format!("%{}%", escape_like_literal(&term));
    let p = binder.push_pattern(like_val, searched.len())?;
    let parts: Vec<String> = searched
        .iter()
        .map(|col_expr| format!("CAST({col_expr} AS TEXT) ILIKE {p} ESCAPE '\\'"))
        .collect();
    Ok(binder.read_apart(parts.len(), format!("({})", parts.join(" OR "))))
}

/// That `text` matches one of `patterns`, which are parameters. `ILIKE` makes a copy of the text in
/// small letters for each pattern, so several are compared with one that is made before.
pub(super) fn is_like_one_of(text: &str, patterns: &[String]) -> String {
    match patterns {
        [pattern] => format!("{text} ILIKE {pattern} ESCAPE '\\'"),
        several => {
            let several = several.iter().map(|pattern| format!("LOWER({pattern})"));
            let several = several.collect::<Vec<_>>().join(", ");
            format!("LOWER({text}) LIKE ANY(ARRAY[{several}])")
        }
    }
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
    compile_held_relation_filter(table, alias, (rel, opts), val, props, None, binder)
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
    reach: Option<&str>,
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
        // Rewrite a bare UUID or a list of them, ObjectID, null, IsNull, NotNull, or scalar
        // operator on FK directly!
        if val.is_null()
            || val.is_string()
            || val.is_array()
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
        let next_depth = opts.relation_depth + 1;
        if next_depth > MAX_FILTER_RELATION_DEPTH {
            return Err(DbError::BadData(format!(
                "Filter relation nesting cannot exceed {MAX_FILTER_RELATION_DEPTH} levels (at '{}').",
                rel.property_name
            )));
        }
        binder.reserve_relation_subquery(MAX_FILTER_RELATION_SUBQUERIES)?;
        let target = relation_target(rel)?;
        let sub_alias = binder.next_alias("m2o");
        let target_ident = quote_table_ident(target.table_name)?;
        let qfk = quote_ident(fk)?;
        let link = format!("{sub_alias}.\"_id\" = {alias}.{qfk}");
        let nested_branch = related_branch(table, (rel, opts), target, nested_map, props);
        let found_first = binder.project_of(alias).filter(|project| {
            let reader = opts.in_project.unwrap_or(props);
            reach.is_some_and(|reach| !reach.is_empty())
                && is_found_first(target, &nested_branch, reader, *project)
        });
        let reached = match (found_first, target.tenant_column) {
            (Some(project), Some(column)) => {
                let project = binder.push(SqlParam::Uuid(project));
                Reached {
                    from: Some(""),
                    link: "",
                    in_project: Some(format!("{sub_alias}.{} = {project}", quote_ident(column)?)),
                }
            }
            _ => Reached {
                from: reach,
                link: &link,
                in_project: in_one_project(table, alias, target, &sub_alias)?,
            },
        };
        let nested_where = compile_single_branch_where(
            target,
            &sub_alias,
            &nested_branch,
            props,
            WhereOptions {
                in_nested_relation: true,
                relation_depth: next_depth,
                in_project: opts.in_project,
                ..WhereOptions::default()
            },
            Some(reached),
            binder,
        )?;
        return Ok(format!(
            "EXISTS (SELECT 1 FROM {target_ident} {sub_alias} WHERE {link} AND ({nested_where}))"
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
            let id = related_id(rel.property_name, val)?;
            let sub = binder.next_alias("m2m");
            let p = binder.push(SqlParam::Uuid(id));
            Ok(format!(
                "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = {p})"
            ))
        }
        Value::Array(items) => {
            let ids = related_ids(rel.property_name, items)?;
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
                        let id = related_id(rel.property_name, val)?;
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
                        let ids = related_ids(rel.property_name, arr)?;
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
                        let ids = related_ids(rel.property_name, arr)?;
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
                        let ids = related_ids(rel.property_name, arr)?;
                        if ids.is_empty() {
                            return Ok("TRUE".to_string());
                        }
                        let mut seen = HashSet::with_capacity(ids.len());
                        let mut parts = Vec::with_capacity(ids.len());
                        for id in ids {
                            if !seen.insert(id) {
                                continue;
                            }
                            binder.reserve_relation_subquery(MAX_FILTER_RELATION_SUBQUERIES)?;
                            let sub = binder.next_alias("m2m");
                            let p = binder.push(SqlParam::Uuid(id));
                            parts.push(format!(
                                "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = {p})"
                            ));
                        }
                        return Ok(all_linked(parts));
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
                                .map(|id| related_id(rel.property_name, &json!(id)))
                                .collect::<Result<Vec<_>, _>>()?;
                            if ids.is_empty() {
                                group_sql.push("FALSE".to_string());
                                continue;
                            }
                            binder.reserve_relation_subquery(MAX_FILTER_RELATION_SUBQUERIES)?;
                            let sub = binder.next_alias("m2m");
                            let p = binder.push(SqlParam::UuidArray(ids));
                            group_sql.push(format!(
                                "EXISTS (SELECT 1 FROM {q_jt} {sub} WHERE {sub}.{q_src} = {alias}.\"_id\" AND {sub}.{q_dst} = ANY({p}::uuid[]))"
                            ));
                        }
                        return Ok(all_linked(group_sql));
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
            let next_depth = opts.relation_depth + 1;
            if next_depth > MAX_FILTER_RELATION_DEPTH {
                return Err(DbError::BadData(format!(
                    "Filter relation nesting cannot exceed {MAX_FILTER_RELATION_DEPTH} levels (at '{}').",
                    rel.property_name
                )));
            }
            binder.reserve_relation_subquery(MAX_FILTER_RELATION_SUBQUERIES)?;
            let target = relation_target(rel)?;
            let sub_jt = binder.next_alias("m2m");
            let sub_t = binder.next_alias("tgt");
            let q_target = quote_table_ident(target.table_name)?;
            let named = format!("{sub_t}.\"_id\" = {sub_jt}.{q_dst}");
            let naming = format!("{sub_jt}.{q_src} = {alias}.\"_id\"");
            let nested_branch = related_branch(table, (rel, opts), target, map, props);
            let nested_where = compile_single_branch_where(
                target,
                &sub_t,
                &nested_branch,
                props,
                WhereOptions {
                    in_nested_relation: true,
                    relation_depth: next_depth,
                    in_project: opts.in_project,
                    ..WhereOptions::default()
                },
                Some(Reached {
                    from: reach,
                    link: &format!("{naming} AND {named}"),
                    in_project: in_one_project(table, alias, target, &sub_t)?,
                }),
                binder,
            )?;
            Ok(format!(
                "EXISTS (SELECT 1 FROM {q_jt} {sub_jt} INNER JOIN {q_target} {sub_t} ON {named} WHERE {naming} AND ({nested_where}))"
            ))
        }
        _ => Err(DbError::BadData(format!(
            "Invalid filter value on many-to-many relation '{}'.",
            rel.property_name
        ))),
    }
}

/// Whether PostgreSQL may compare the records of `target` in `project` with `branch`, a filter
/// through a relation, before it knows what names them: of a workflow a project has few and of its
/// runs very many, which an index finds by the workflow. The caller reads what they compare of
/// every workflow there, so it tells them nothing.
fn is_found_first(
    target: &PgTableDescriptor,
    branch: &ScopedQueryBranch,
    props: &InteractionProps,
    project: Uuid,
) -> bool {
    target.table_name == "Workflow"
        && branch.scope_predicates.is_empty()
        && crate::related_columns::reads_every_record(target, &branch.query, props, project)
}

/// That the related record `related` of `target` is of the project of the row `alias` of `table`
/// that names it, or of none, as the probes that OneUptime runs for everybody are. An ID that leads
/// into another project, which an earlier release may have stored, leads to nothing.
pub(super) fn in_one_project(
    table: &PgTableDescriptor,
    alias: &str,
    target: &PgTableDescriptor,
    related: &str,
) -> Result<Option<String>, DbError> {
    let (Some(own), Some(theirs)) = (table.tenant_column, target.tenant_column) else {
        return Ok(None);
    };
    let of_none = find_column(target, theirs).is_some_and(|column| column.nullable);
    let theirs = format!("{related}.{}", quote_ident(theirs)?);
    let same = format!("{theirs} = {alias}.{}", quote_ident(own)?);
    Ok(Some(as_a_check(&if of_none {
        format!("({same} OR {theirs} IS NULL)")
    } else {
        same
    })))
}

/// `condition`, which PostgreSQL only checks: it expects it to leave out no row, and looks for none
/// by it. To PostgreSQL a project is a small part of any table, and it cannot know that the rows of
/// a project name records of that project. It would plan a list of thousands as one of two or
/// three, and read it for minutes.
pub(super) fn as_a_check(condition: &str) -> String {
    format!("NULLIF({condition}, FALSE) IS NOT NULL")
}

/// How many conditions on a list of linked records PostgreSQL may make joins of. What it takes to
/// plan those grows with the square of their number: 64 took a quarter of a gigabyte.
const MAX_JOINED_CONDITIONS: usize = 8;

/// The records that each of `links` is true of. What is under an OR is never a join: PostgreSQL
/// looks up the later ones for each record that is left.
fn all_linked(mut links: Vec<String>) -> String {
    for link in links.iter_mut().skip(MAX_JOINED_CONDITIONS) {
        *link = format!("({link} OR FALSE)");
    }
    format!("({})", links.join(" AND "))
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
        opts.in_project.unwrap_or(props),
    ));
    if target.table_name == crate::pending_invitee_profiles::USER_TABLE_NAME
        && !crate::pending_invitee_profiles::sees_every_profile(props)
        && crate::pending_invitee_profiles::filter_targets_profile_columns(filter)
    {
        if let Some(reader) =
            crate::pending_invitee_profiles::profile_reader(props, opts.project(), None)
        {
            scope_predicates.push(ScopePredicate::NotPendingInvitee(reader));
        }
    }
    ScopedQueryBranch {
        query: filter.clone(),
        scope_predicates,
    }
}

/// The rows of `table` that the filter by owners `map` finds, for who asks with `props`, by the
/// owners that they read as `reader`: in the one project of several that this is a part for.
pub(super) fn compile_owned_by(
    table: &PgTableDescriptor,
    alias: &str,
    map: &Map<String, Value>,
    (props, reader): (&InteractionProps, &InteractionProps),
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let entry = OwnerTableRegistry::get(table.table_name).ok_or_else(|| {
        DbError::BadData(format!(
            "Table '{}' does not support ownership filters.",
            table.table_name
        ))
    })?;
    let asked = OwnedByFilter::read(map).map_err(DbError::BadData)?;
    let (user_ids, team_ids) = owners_asked_for(&asked, props)?;

    let q_ut = quote_ident(entry.owner_user_table)?;
    let q_tt = quote_ident(entry.owner_team_table)?;
    let q_fk = quote_ident(entry.fk_column)?;
    // Of the owner rows `row`, only those the one who asks reads.
    let read = |owners: &str, row: &str, binder: &mut ParamBinder| {
        let conditions = crate::related_columns::owner_rows_read(owners, reader);
        let mut read = String::new();
        for condition in conditions {
            read.push_str(&format!(" AND {}", condition.compile(row, binder)?));
        }
        Ok::<_, DbError>(read)
    };

    match asked.matches {
        OwnersMatch::AnyOwner => {
            let record = OwnedRecord::new(alias, binder);
            let su = binder.next_alias("ou");
            let st = binder.next_alias("ot");
            let read_user = read(entry.owner_user_table, &su, binder)?;
            let read_team = read(entry.owner_team_table, &st, binder)?;
            Ok(record.is_in(&[
                record.select(&q_ut, &su, &q_fk, &read_user),
                record.select(&q_tt, &st, &q_fk, &read_team),
            ]))
        }
        OwnersMatch::NoOwner => {
            let su = binder.next_alias("ou");
            let st = binder.next_alias("ot");
            let read_user = read(entry.owner_user_table, &su, binder)?;
            let read_team = read(entry.owner_team_table, &st, binder)?;
            Ok(format!(
                "(NOT EXISTS (SELECT 1 FROM {q_ut} {su} WHERE {su}.{q_fk} = {alias}.\"_id\" AND {} AND {su}.\"deletedAt\" IS NULL{read_user}) AND NOT EXISTS (SELECT 1 FROM {q_tt} {st} WHERE {st}.{q_fk} = {alias}.\"_id\" AND {} AND {st}.\"deletedAt\" IS NULL{read_team}))",
                is_of_its_project(&su, alias),
                is_of_its_project(&st, alias),
            ))
        }
        OwnersMatch::AnyOf => {
            // The teams of somebody who is in none own nothing.
            if user_ids.is_empty() && team_ids.is_empty() {
                return Ok("FALSE".to_string());
            }
            let record = OwnedRecord::new(alias, binder);
            let mut selects = Vec::new();
            if !user_ids.is_empty() {
                let su = binder.next_alias("ou");
                let p = binder.push(SqlParam::UuidArray(user_ids));
                let read = read(entry.owner_user_table, &su, binder)?;
                let owned_by = format!(" AND {su}.\"userId\" = ANY({p}::uuid[]){read}");
                selects.push(record.select(&q_ut, &su, &q_fk, &owned_by));
            }
            if !team_ids.is_empty() {
                let st = binder.next_alias("ot");
                let p = binder.push(SqlParam::UuidArray(team_ids));
                let read = read(entry.owner_team_table, &st, binder)?;
                let owned_by = format!(" AND {st}.\"teamId\" = ANY({p}::uuid[]){read}");
                selects.push(record.select(&q_tt, &st, &q_fk, &owned_by));
            }
            Ok(record.is_in(&selects))
        }
        OwnersMatch::NoneOf => {
            let mut branches = Vec::new();
            if !user_ids.is_empty() {
                let su = binder.next_alias("ou");
                let p = binder.push(SqlParam::UuidArray(user_ids));
                let read = read(entry.owner_user_table, &su, binder)?;
                branches.push(format!(
                    "EXISTS (SELECT 1 FROM {q_ut} {su} WHERE {su}.{q_fk} = {alias}.\"_id\" AND {} AND {su}.\"deletedAt\" IS NULL AND {su}.\"userId\" = ANY({p}::uuid[]){read})", is_of_its_project(&su, alias)
                ));
            }
            if !team_ids.is_empty() {
                let st = binder.next_alias("ot");
                let p = binder.push(SqlParam::UuidArray(team_ids));
                let read = read(entry.owner_team_table, &st, binder)?;
                branches.push(format!(
                    "EXISTS (SELECT 1 FROM {q_tt} {st} WHERE {st}.{q_fk} = {alias}.\"_id\" AND {} AND {st}.\"deletedAt\" IS NULL AND {st}.\"teamId\" = ANY({p}::uuid[]){read})", is_of_its_project(&st, alias)
                ));
            }
            // The teams of somebody who is in none own nothing.
            if branches.is_empty() {
                return Ok("TRUE".to_string());
            }
            Ok(format!("NOT ({})", branches.join(" OR ")))
        }
    }
}

/// The people and the teams `asked` names: by their IDs, and the person who asks (`me`) and the
/// teams they are in (`myTeams`), as this request knows them (Node's `OwnedBy.withReader`). A
/// request that no signed-in person makes knows neither and is refused: with nobody in their
/// place, the filter would find no record or, as "none of these", every one.
fn owners_asked_for(
    asked: &OwnedByFilter,
    props: &InteractionProps,
) -> Result<(Vec<Uuid>, Vec<Uuid>), DbError> {
    let mut user_ids = parse_uuid_list(&format!("{OWNED_BY_QUERY_KEY}.userIds"), &asked.user_ids)?;
    let mut team_ids = parse_uuid_list(&format!("{OWNED_BY_QUERY_KEY}.teamIds"), &asked.team_ids)?;
    if asked.me {
        let person = props.signed_in_person().ok_or_else(|| {
            DbError::BadData(format!(
                "\"{OWNED_BY_QUERY_KEY}\" with me names the person asking, and this request is not made by a signed-in person (an API key is none). Name the people by their IDs, in userIds."
            ))
        })?;
        let person = validate_uuid(person)?;
        if !user_ids.contains(&person) {
            user_ids.push(person);
        }
    }
    if asked.my_teams {
        let teams = props.teams_of_person().ok_or_else(|| {
            DbError::BadData(format!(
                "\"{OWNED_BY_QUERY_KEY}\" with myTeams names the teams the person asking is a member of in the project, and this request has none to read: it is not made by a signed-in person in one project. Name the teams by their IDs, in teamIds."
            ))
        })?;
        for team in teams {
            let team = validate_uuid(team)?;
            if !team_ids.contains(&team) {
                team_ids.push(team);
            }
        }
    }
    Ok((user_ids, team_ids))
}

/// The records linked to some records through the relations a `LinkedTo` filter names (Node's
/// `QueryUtil.getLinkedToCondition`): a list of linked records, one kept in a table of its own
/// (`Team.members`), or a column holding the id of one. Any other name is refused: a relation to
/// one record goes by its id column (`monitorId`, not `monitor`), whose own read is what the
/// filter was held to.
fn compile_linked_to(
    table: &PgTableDescriptor,
    alias: &str,
    map: &Map<String, Value>,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let asked = LinkedToFilter::read(map).map_err(DbError::BadData)?;
    let mut branches = Vec::with_capacity(asked.relations.len());
    for (rel_name, records) in &asked.relations {
        let ids = parse_uuid_list(&format!("{LINKED_TO_QUERY_KEY}.{rel_name}"), records)?;
        if let Some(link) = find_link_table_relation(table.table_name, rel_name) {
            let q_lt = quote_ident(link.link_table)?;
            let q_rec = quote_ident(link.record_column)?;
            let q_lnk = quote_ident(link.linked_column)?;
            let sub = binder.next_alias("lt");
            let p = binder.push(SqlParam::UuidArray(ids));
            branches.push(format!(
                "EXISTS (SELECT 1 FROM {q_lt} {sub} WHERE {sub}.{q_rec} = {alias}.\"_id\" AND {sub}.\"deletedAt\" IS NULL AND {sub}.{q_lnk} = ANY({p}::uuid[]))"
            ));
        } else if let Some(rel) =
            find_relation(table, rel_name).filter(|rel| rel.relation_type == "many-to-many")
        {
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
        } else if let Some(col) = find_column(table, rel_name).filter(|col| col.sql_type == "uuid")
        {
            let q_col = quote_ident(col.name)?;
            let p = binder.push(SqlParam::UuidArray(ids));
            branches.push(format!("{alias}.{q_col} = ANY({p}::uuid[])"));
        } else {
            let records = Some(table.plural_name).filter(|name| !name.is_empty());
            return Err(DbError::BadData(format!(
                "\"{rel_name}\" is not a relation \"{LINKED_TO_QUERY_KEY}\" can filter {} by: a list of linked records (such as \"monitors\") or the ID of one (such as \"monitorId\").",
                records.unwrap_or("records")
            )));
        }
    }

    Ok(any_or_none_of(asked.matches, &branches))
}

/// The records any of `conditions` is true of or, for `NoneOf`, none is: there is at least one, as
/// a filter that names nothing is refused. Of an empty column a comparison is neither true nor
/// false: such a record is among the second, as a list's "is not" keeps it (Node's
/// `QueryHelper.isNotTrue`).
fn any_or_none_of(matches: ListMatch, conditions: &[String]) -> String {
    let any = format!("({})", conditions.join(" OR "));
    match matches {
        ListMatch::AnyOf => any,
        ListMatch::NoneOf => format!("({any} IS NOT TRUE)"),
    }
}

fn compile_filter_groups(
    table: &PgTableDescriptor,
    alias: &str,
    map: &Map<String, Value>,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let (matches, groups) = read_filter_groups(map).map_err(DbError::BadData)?;
    let scalar_opts = WhereOptions {
        include_deleted: true,
        scalar_only: true,
        ..WhereOptions::default()
    };

    let mut group_frags = Vec::with_capacity(groups.len());
    for group in groups.iter().filter_map(Value::as_object) {
        let branch = ScopedQueryBranch {
            query: group.clone(),
            scope_predicates: Vec::new(),
        };
        let frag =
            compile_single_branch_where(table, alias, &branch, props, scalar_opts, None, binder)?;
        group_frags.push(format!("({frag})"));
    }
    Ok(any_or_none_of(matches, &group_frags))
}

fn compile_scalar_column_filter(
    table_name: &str,
    alias: &str,
    col: &PgColumnDescriptor,
    val: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let col_ref = column_expr_sql(table_name, col.name, alias)?;
    let asked = compile_scalar_expr_filter(&col_ref, col, val, binder)?;
    Ok(match computed_column_sql(table_name, col.name, alias) {
        Some(_) => binder.read_apart(READS_OF_A_COMPUTED_COLUMN, asked),
        None => asked,
    })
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
    if col.sql_type != "bytea" {
        reject_nul_in_filter_value(col.name, val)?;
    }
    // An empty ID is no record's.
    if col.sql_type == "uuid" && val.as_str() == Some("") {
        return Ok("FALSE".to_string());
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
                        let p = bind_compared_value(col, inner, binder)?;
                        return Ok(format!("{col_ref} = {p}"));
                    }
                    ObjectType::EqualToOrNull => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        if inner.is_null() {
                            return Ok(format!("{col_ref} IS NULL"));
                        }
                        let p = bind_compared_value(col, inner, binder)?;
                        return Ok(format!("({col_ref} = {p} OR {col_ref} IS NULL)"));
                    }
                    ObjectType::NotEqual => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        if inner.is_null() {
                            return Ok(format!("{col_ref} IS NOT NULL"));
                        }
                        let p = bind_compared_value(col, inner, binder)?;
                        return Ok(format!("{col_ref} <> {p}"));
                    }
                    ObjectType::NotEqualOrNull => {
                        let inner = map.get("value").unwrap_or(&Value::Null);
                        let p = bind_compared_value(col, inner, binder)?;
                        return Ok(format!("({col_ref} <> {p} OR {col_ref} IS NULL)"));
                    }
                    ObjectType::GreaterThan => {
                        let p = bind_compared_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("{col_ref} > {p}"));
                    }
                    ObjectType::GreaterThanOrEqual => {
                        let p = bind_compared_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("{col_ref} >= {p}"));
                    }
                    ObjectType::GreaterThanOrNull => {
                        let p = bind_compared_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("({col_ref} > {p} OR {col_ref} IS NULL)"));
                    }
                    ObjectType::LessThan => {
                        let p = bind_compared_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("{col_ref} < {p}"));
                    }
                    ObjectType::LessThanOrEqual => {
                        let p = bind_compared_value(
                            col,
                            map.get("value").unwrap_or(&Value::Null),
                            binder,
                        )?;
                        return Ok(format!("{col_ref} <= {p}"));
                    }
                    ObjectType::LessThanOrNull => {
                        let p = bind_compared_value(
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
                        let p_start = bind_compared_value(col, start, binder)?;
                        let p_end = bind_compared_value(col, end, binder)?;
                        let end_op = if includes_end { "<=" } else { "<" };
                        return Ok(format!(
                            "({col_ref} >= {p_start} AND {col_ref} {end_op} {p_end})"
                        ));
                    }
                    ObjectType::Search
                    | ObjectType::StartsWith
                    | ObjectType::EndsWith
                    | ObjectType::NotContains => {
                        let text = escape_like_literal(&searched_text(map)?);
                        let pattern = match op {
                            ObjectType::StartsWith => format!("{text}%"),
                            ObjectType::EndsWith => format!("%{text}"),
                            _ => format!("%{text}%"),
                        };
                        let p = binder.push_pattern(pattern, 1)?;
                        let text_ref = format!("CAST({col_ref} AS TEXT)");
                        let asked = if op == ObjectType::NotContains {
                            format!("({col_ref} IS NULL OR {text_ref} NOT ILIKE {p} ESCAPE '\\')")
                        } else {
                            format!("{text_ref} ILIKE {p} ESCAPE '\\'")
                        };
                        return Ok(binder.read_apart(1, asked));
                    }
                    ObjectType::Wildcard | ObjectType::NotWildcard => {
                        let globs = extract_wildcard_patterns(map)?;
                        let is_any = op == ObjectType::Wildcard;
                        if globs.is_empty() {
                            return Ok(if is_any { "FALSE" } else { "TRUE" }.to_string());
                        }
                        let patterns = globs
                            .iter()
                            .map(|glob| binder.push_pattern(glob_to_like_pattern(glob), 1))
                            .collect::<Result<Vec<_>, _>>()?;
                        let any = is_like_one_of(&format!("CAST({col_ref} AS TEXT)"), &patterns);
                        let asked = if is_any {
                            format!("({any})")
                        } else {
                            format!("({col_ref} IS NULL OR NOT ({any}))")
                        };
                        return Ok(binder.read_apart(1, asked));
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
                        // The column holds one value: that one, or each of a list as one
                        // parameter, which an index is no help with.
                        return match arr.as_slice() {
                            [] => Ok("TRUE".to_string()),
                            [only] => {
                                let p = bind_compared_value(col, only, binder)?;
                                Ok(format!("{col_ref} = {p}"))
                            }
                            several => {
                                let array_expr = bind_column_array(col, several, binder)?;
                                Ok(format!("{col_ref} = ALL({array_expr})"))
                            }
                        };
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

    // A list is any of its values (Node's `QueryHelper.any`), where the column holds no list.
    if let Some(values) = val.as_array().filter(|_| col.sql_type != "jsonb") {
        if values.is_empty() {
            return Ok("FALSE".to_string());
        }
        let values = bind_column_array(col, values, binder)?;
        return Ok(format!("{col_ref} = ANY({values})"));
    }

    let p = bind_compared_value(col, val, binder)?;
    Ok(format!("{col_ref} = {p}"))
}

/// The text a search looks for: a number by its digits, and nothing of the white space around it,
/// which a paste brings along. A search without a text finds every record that has one.
pub(crate) fn searched_text(search: &Map<String, Value>) -> Result<String, DbError> {
    let asked = search.get("value").unwrap_or(&Value::Null);
    match unwrap_typed_wire_scalar(asked)? {
        Value::Null => Ok(String::new()),
        asked @ (Value::String(_) | Value::Number(_)) => {
            let text = text_of(&asked);
            if text.contains('\0') {
                return Err(DbError::BadData(
                    "Search filter cannot contain a null byte.".to_string(),
                ));
            }
            Ok(text.trim().to_string())
        }
        _ => {
            let tag = search.get("_type").and_then(Value::as_str);
            let tag = tag.unwrap_or("A search");
            Err(DbError::BadData(format!(
                "{tag} takes a text or a number as its value."
            )))
        }
    }
}

/// The patterns of a wildcard filter, without the white space around each.
pub(crate) fn extract_wildcard_patterns(map: &Map<String, Value>) -> Result<Vec<String>, DbError> {
    let globs = match map.get("value") {
        Some(Value::String(single)) => vec![single.trim().to_string()],
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or_else(|| {
                    DbError::BadData("Wildcard patterns must be strings.".to_string())
                })?;
                out.push(s.trim().to_string());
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
    if globs.iter().any(|g| g.contains('\0')) {
        return Err(DbError::BadData(
            "Wildcard filter cannot contain a null byte.".to_string(),
        ));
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

/// The IDs a filter compares `column` with.
pub(super) fn parse_uuid_list(column: &str, items: &[Value]) -> Result<Vec<Uuid>, DbError> {
    let id_of = |item| extract_uuid(item).map_err(|_| invalid_id_in_query(column, item));
    items.iter().map(id_of).collect()
}

/// The ID of a related record a filter through `relation` names: by its ID, or as itself.
fn related_id(relation: &str, record: &Value) -> Result<Uuid, DbError> {
    let id = record.get("_id").filter(|id| !id.is_null());
    let id = id.unwrap_or(record);
    extract_uuid(id).map_err(|_| invalid_id_in_query(relation, id))
}

fn related_ids(relation: &str, records: &[Value]) -> Result<Vec<Uuid>, DbError> {
    let id_of = |record| related_id(relation, record);
    records.iter().map(id_of).collect()
}
