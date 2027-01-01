//! 100% parameterized PostgreSQL SQL compiler (`$1..$N`, ZERO user-value interpolation).
//!
//! Supports:
//! - All 56 OneUptime `ObjectType` wrappers & query operators
//! - `UUIDColumnFilter` normalization & strict Postgres UUID validation
//! - Many-to-One relation filter rewrite (direct FK equality + nested `EXISTS`)
//! - Many-to-Many (`EntityArray`) `EXISTS` subqueries (zero row-multiplying `JOIN`s)
//! - Composite `owners` (`OwnedBy`), `linkedTo` (`LinkedTo`), and scalar-only `filterGroups` (`FilterGroups`)
//! - JSONB `customFields` bound-key (`CAST($k AS TEXT)`), scalar+array `@>`, and guarded numeric ordering
//! - `Select` sanitizer (`_id` inclusion, relation `true -> {_id: true}`, max depth `< 3`)
//! - Default sort (`@ListOrderColumn` or `createdAt DESC`) + `_id ASC` tiebreaker
//! - `PagedFind` execution planner (`SinglePrimaryKeyLookup`, `FlatSingleQuery`, `TwoStepToManyPaging`, `ReadApartMultiToMany`)
//! - `CappedCount` (`LIMIT upTo + 1`), `CountByGroup` (`1..=3` cols, max `1000` groups, `hasMore`)
//! - `RetiredColumns` query/select/sort handling and soft-delete `"deletedAt" IS NULL` default

use crate::criteria_switch;
use crate::deleted_resource_limits;
use crate::empty_values::falls_back_to_its_default;
use crate::last_collected;
use crate::metadata::{
    find_column, find_relation, is_count_by_group_column, is_retired_column, list_order_spec,
    target_table_of, ListOrderSpec,
};
use crate::props::{DbError, InteractionProps};
use crate::typed_values::refused_value;
use chrono::{DateTime, Utc};
#[cfg(test)]
use ou_schema_ir::PgRelationDescriptor;
use ou_schema_ir::PgTableDescriptor;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

mod json_columns;
mod no_such_field;
pub(crate) mod values;
pub(crate) mod where_clause;

#[cfg(test)]
use values::{accepts_json_text_on_write, value_to_plain_string};
use values::{bind_column_array, bind_compared_value, reject_nul_in_filter_value};
pub use values::{
    bind_column_value, decode_bytea_value, decode_pg_bytea_hex, unwrap_typed_wire_scalar,
    written_boolean,
};
pub(crate) use values::{clean_nul_write_columns, stringify_json_text_columns};
pub use where_clause::{
    compile_branches_where, OwnerTables, ScopePredicate, ScopedQueryBranch, WhereOptions,
};
#[cfg(test)]
use where_clause::{compile_owned_by, compile_relation_filter, m2m_join_table, m2o_join_column};
#[cfg(any(test, feature = "testkit"))]
pub(crate) use where_clause::{extract_wildcard_patterns, searched_text};
use where_clause::{parse_uuid_list, relation_target};

/// Example UUID cited in malformed UUID validation errors.
pub const EXAMPLE_UUID: &str = "550e8400-e29b-41d4-a716-446655440000";
/// Maximum glob patterns permitted in a single `Wildcard`/`NotWildcard` filter.
pub const MAX_WILDCARD_PATTERNS: usize = 50;
/// Maximum keys permitted in a single JSONB (`customFields`) query object.
pub const MAX_JSON_QUERY_KEYS: usize = 50;
/// Maximum values per key in a JSONB `Includes` filter, or in one of its kin.
pub const MAX_JSON_QUERY_VALUES_PER_KEY: usize = 200;
/// Maximum length of a JSONB query key, in the UTF-16 units Node counts.
pub const MAX_JSON_QUERY_KEY_LENGTH: usize = 500;
/// How many bytes of SQL the conditions a request asks for may come to. PostgreSQL takes a hundred
/// times that in memory and more to plan them, and no time limit ends that half-way: the longest
/// filter on a custom field, of 200 values, comes to 23 KB.
const MAX_CONDITIONS_LENGTH: usize = 256 * 1024;
/// What each project's part may always come to, in a read across a great many.
const MIN_CONDITIONS_LENGTH: usize = 1024;
/// How many relation subqueries each project's part may always have.
const MIN_RELATION_SUBQUERIES: usize = 4;
/// How many characters of text one query looks for in all, in the columns it searches for a part
/// of what they hold. One comparison takes PostgreSQL as long as the stored text times the text
/// looked for, and no time limit ends it half-way: this much takes about five seconds for each
/// megabyte of a stored text made to match almost everywhere.
pub const MAX_SEARCHED_CHARACTERS: usize = 8_192;
/// What a shorter text counts as, so that a great many short ones come to an end too.
const MIN_SEARCHED_CHARACTERS: usize = 16;

/// What `pattern` counts of [`MAX_SEARCHED_CHARACTERS`] in each column it is looked for in.
fn searched_characters(pattern: &str) -> usize {
    pattern.chars().count().max(MIN_SEARCHED_CHARACTERS)
}

/// `globs` in the lists that one `Wildcard` filter takes each, for what OneUptime itself looks up
/// by many names: so many patterns, and so much text that a quarter of what a query may look for
/// is left to its other conditions.
pub fn wildcard_batches(globs: impl IntoIterator<Item = String>) -> Vec<Vec<String>> {
    let mut batches: Vec<Vec<String>> = Vec::new();
    let mut searched = 0;
    for glob in globs {
        let length = searched_characters(&glob_to_like_pattern(&glob));
        searched += length;
        match batches.last_mut() {
            Some(batch)
                if batch.len() < MAX_WILDCARD_PATTERNS
                    && searched <= MAX_SEARCHED_CHARACTERS * 3 / 4 =>
            {
                batch.push(glob);
            }
            _ => {
                batches.push(vec![glob]);
                searched = length;
            }
        }
    }
    batches
}
/// Maximum columns in a single `count-by-group` request.
pub const COUNT_BY_GROUP_MAX_COLUMNS: usize = 3;
/// Maximum groups returned by `count-by-group` (`hasMore: true` if exceeded).
pub const COUNT_BY_GROUP_MAX_GROUPS: usize = 1_000;
/// Maximum relation nesting depth allowed in `select` (depth `>= 3` is rejected).
pub const MAX_SELECT_DEPTH: usize = 2;

/// Regex used in Postgres SQL to guard numeric casts on arbitrary JSONB text values.
pub const NUMERIC_TEXT_SQL_REGEX: &str = r"^\s*-?[0-9]+(\.[0-9]+)?\s*$";

/// Strongly-typed bound SQL parameter (`$1..$N`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SqlParam {
    /// `TEXT` / `VARCHAR`.
    Text(String),
    /// `UUID`.
    Uuid(Uuid),
    /// `BOOLEAN`.
    Bool(bool),
    /// `BIGINT` / `INTEGER`.
    I64(i64),
    /// `DOUBLE PRECISION` / `NUMERIC`.
    F64(f64),
    /// `JSONB` payload.
    Json(Value),
    /// `BYTEA` binary bytes.
    Bytes(Vec<u8>),
    /// `TIMESTAMPTZ`.
    Timestamp(DateTime<Utc>),
    /// `TEXT[]`.
    TextArray(Vec<String>),
    /// `UUID[]`.
    UuidArray(Vec<Uuid>),
    /// Explicit SQL `NULL`, whose type PostgreSQL reads from where it stands.
    Null,
    /// `NULL` of a whole number, typed as [`Self::I64`] is. A connection keeps each statement with
    /// the types it first ran with, and a `NULL` PostgreSQL read as an `integer` would leave the
    /// next number, which comes as a `bigint`, one the statement cannot read.
    NullI64,
}

/// Fully compiled PostgreSQL statement with strictly positional `$1..$N` parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledSql {
    /// Parameterized SQL string.
    pub sql: String,
    /// Ordered bound parameter values (`params[i]` binds to `$(i + 1)`).
    pub params: Vec<SqlParam>,
}

/// Maximum nesting depth of related-record `sort` objects (e.g. `a.b.c`).
pub const MAX_SORT_RELATION_DEPTH: usize = 3;

/// Maximum distinct `LEFT JOIN`s generated for `ORDER BY` relation sorting.
const MAX_SORT_JOINS: usize = 16;

/// Sequential `$1..$N` parameter allocator.
#[derive(Debug, Default)]
pub struct ParamBinder {
    params: Vec<SqlParam>,
    alias_counter: usize,
    relation_subqueries: usize,
    searched_characters: usize,
    conditions_length: usize,
    /// How many projects the query reads, each in a part of its own.
    projects: usize,
}

impl ParamBinder {
    /// Creates an empty parameter binder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Binds `param` and returns its PostgreSQL placeholder (`"$1"`, `"$2"`, ...).
    pub fn push(&mut self, param: SqlParam) -> String {
        self.params.push(param);
        format!("${}", self.params.len())
    }

    /// Binds `pattern`, which so many columns are searched for, and returns its placeholder. What
    /// a query looks for in all is at most [`MAX_SEARCHED_CHARACTERS`] long.
    pub(crate) fn push_pattern(
        &mut self,
        pattern: String,
        columns: usize,
    ) -> Result<String, DbError> {
        self.searched_characters += searched_characters(&pattern) * columns;
        if self.searched_characters > MAX_SEARCHED_CHARACTERS {
            return Err(DbError::BadData(format!(
                "A query can look for at most {MAX_SEARCHED_CHARACTERS} characters in all, counted for each column it looks in. Search for a shorter text, or for fewer at once."
            )));
        }
        Ok(self.push(SqlParam::Text(pattern)))
    }

    /// Generates a unique table/subquery alias (`r1`, `r2`, ...).
    pub fn next_alias(&mut self, prefix: &str) -> String {
        self.alias_counter += 1;
        format!("{prefix}{}", self.alias_counter)
    }

    /// Counts `length` more bytes of conditions that the request asks for.
    pub(crate) fn reserve_conditions(&mut self, length: usize) -> Result<(), DbError> {
        self.conditions_length += length;
        if self.conditions_length > MAX_CONDITIONS_LENGTH.max(self.projects * MIN_CONDITIONS_LENGTH)
        {
            return Err(DbError::BadData(
                "This query has too many conditions. Filter by fewer values at once.".to_string(),
            ));
        }
        Ok(())
    }

    /// Reserves one nested relation `EXISTS` subquery slot, failing closed when a query
    /// attempts pathological branching fan-out across self-referential or deep relations. The
    /// projects of a read across several share `max` of them, and each has a few of its own.
    pub(crate) fn reserve_relation_subquery(&mut self, max: usize) -> Result<(), DbError> {
        let max = (max / self.projects.max(1)).max(MIN_RELATION_SUBQUERIES);
        self.relation_subqueries += 1;
        if self.relation_subqueries > max {
            return Err(DbError::BadData(
                "Query filters reference too many nested relations.".to_string(),
            ));
        }
        Ok(())
    }

    /// Counts the relation subqueries and the text looked for anew: the next part of a query
    /// across `projects` starts, which asks the same of rows of its own.
    pub(crate) fn start_project_part(&mut self, projects: usize) {
        self.relation_subqueries = 0;
        self.searched_characters = 0;
        self.projects = projects;
    }

    /// Borrows all parameters bound so far.
    pub(crate) fn params(&self) -> &[SqlParam] {
        &self.params
    }

    /// Consumes the binder and returns all bound parameters.
    pub fn into_params(self) -> Vec<SqlParam> {
        self.params
    }
}

/// A table's name, validated and double-quoted.
pub fn quote_table_ident(table_name: &str) -> Result<String, DbError> {
    quote_ident(table_name)
}

/// Returns `true` when `(table_name, col_name)` is one of Node's TypeORM `@VirtualColumn`
/// computed columns (present in `schema-ir` for API/UI projection and filtering, but computed via
/// SQL rather than stored as a physical PostgreSQL column, `#14404`).
pub fn is_virtual_column(table_name: &str, col_name: &str) -> bool {
    matches!(
        (table_name, col_name),
        ("LlmProvider", "hasAdditionalParams")
            | ("ExternalMcpServer", "headerNames")
            | (
                "InventoryItem",
                "inventoryStatus"
                    | "securityPatchStatus"
                    | "agentPermissionsStatus"
                    | "placementCluster"
                    | "placementHost"
                    | "placementDatacenter"
            )
    )
}

/// PostgreSQL expression for Node's TypeORM `@VirtualColumn`s on `table_name` aliased as `alias`.
/// Returns `None` for ordinary stored columns.
pub fn virtual_column_sql(table_name: &str, col_name: &str, alias: &str) -> Option<String> {
    // Matches `TRIMMED_CHARACTERS_SQL` in `Common/Utils/Inventory/InventoryItemPlacement.ts`.
    const TRIMMED_CHARS_SQL: &str = "chr(9) || chr(10) || chr(11) || chr(12) || chr(13) || chr(32) || chr(160) || chr(5760) || chr(8192) || chr(8193) || chr(8194) || chr(8195) || chr(8196) || chr(8197) || chr(8198) || chr(8199) || chr(8200) || chr(8201) || chr(8202) || chr(8232) || chr(8233) || chr(8239) || chr(8287) || chr(12288) || chr(65279)";
    let read_attr = |col: &str, key: &str| {
        format!(
            "NULLIF(BTRIM(CASE WHEN jsonb_typeof({alias}.\"{col}\" -> '{key}') = 'string' THEN {alias}.\"{col}\" ->> '{key}' END, {TRIMMED_CHARS_SQL}), '')"
        )
    };
    let coalesce_attr = |key: &str| {
        format!(
            "COALESCE({}, {})",
            read_attr("descriptiveAttributes", key),
            read_attr("identifyingAttributes", key)
        )
    };

    match (table_name, col_name) {
        ("LlmProvider", "hasAdditionalParams") => Some(format!(
            "COALESCE({alias}.\"additionalParams\" NOT IN ('null'::jsonb, '{{}}'::jsonb, '[]'::jsonb, '\"\"'::jsonb), false)"
        )),
        ("ExternalMcpServer", "headerNames") => Some(format!(
            "CASE WHEN jsonb_typeof({alias}.\"headers\") = 'object' THEN (SELECT string_agg(\"headerName\", ', ' ORDER BY \"headerName\") FROM jsonb_object_keys({alias}.\"headers\") AS \"headerName\") END"
        )),
        ("InventoryItem", "inventoryStatus") => Some(format!(
            "CASE WHEN {alias}.\"source\" IS DISTINCT FROM 'discovered' AND ({alias}.\"source\" IS DISTINCT FROM 'inventory' OR {alias}.\"resourceType\" IS DISTINCT FROM 'ManagedDevice') THEN 'not-tracked' WHEN {alias}.\"lastSeenAt\" IS NULL THEN 'never' WHEN {alias}.\"lastSeenAt\" > CURRENT_TIMESTAMP - INTERVAL '31 minutes' THEN 'live' WHEN {alias}.\"lastSeenAt\" > CURRENT_TIMESTAMP - INTERVAL '1441 minutes' THEN 'recent' ELSE 'stale' END"
        )),
        ("InventoryItem", "securityPatchStatus") => Some(format!(
            "CASE WHEN ({alias}.\"descriptiveAttributes\" ->> 'android.os.security_patch') ~ '^[0-9]{{4}}-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])$' THEN CASE WHEN ({alias}.\"descriptiveAttributes\" ->> 'android.os.security_patch') < to_char((CURRENT_TIMESTAMP AT TIME ZONE 'UTC')::date - 90, 'YYYY-MM-DD') THEN 'outOfDate' ELSE 'upToDate' END ELSE NULL END"
        )),
        ("InventoryItem", "agentPermissionsStatus") => Some(format!(
            "CASE WHEN btrim({alias}.\"descriptiveAttributes\" ->> 'oneuptime.agent.permissions.missing') = 'none' THEN 'granted' WHEN btrim({alias}.\"descriptiveAttributes\" ->> 'oneuptime.agent.permissions.missing') ~ '^(READ_LOGS|READ_DROPBOX_DATA|GET_USAGE_STATS)( (READ_LOGS|READ_DROPBOX_DATA|GET_USAGE_STATS))*$' THEN 'missing' ELSE NULL END"
        )),
        ("InventoryItem", "placementCluster") => Some(format!(
            "(CASE WHEN {alias}.\"entityType\" IN ('vmware.vm', 'vmware.host') THEN {} WHEN {alias}.\"entityType\" IN ('proxmox.node', 'proxmox.guest') THEN {} WHEN {alias}.\"entityType\" IN ('k8s.namespace', 'k8s.node', 'k8s.pod', 'k8s.deployment') THEN {} ELSE NULL END)",
            coalesce_attr("vcenter.cluster.name"),
            coalesce_attr("proxmox.cluster.name"),
            coalesce_attr("k8s.cluster.name"),
        )),
        ("InventoryItem", "placementHost") => Some(format!(
            "(CASE WHEN {alias}.\"entityType\" IN ('vmware.vm') THEN {} WHEN {alias}.\"entityType\" IN ('openstack.instance') THEN {} ELSE NULL END)",
            coalesce_attr("vcenter.host.name"),
            coalesce_attr("openstack.hypervisor.name"),
        )),
        ("InventoryItem", "placementDatacenter") => Some(format!(
            "(CASE WHEN {alias}.\"entityType\" IN ('vmware.vm', 'vmware.host', 'vmware.cluster', 'vmware.datastore') THEN {} ELSE NULL END)",
            coalesce_attr("vcenter.datacenter.name"),
        )),
        _ => None,
    }
}

/// What a column is read as, where that is not what is stored in it.
fn computed_column_sql(table_name: &str, col_name: &str, alias: &str) -> Option<String> {
    virtual_column_sql(table_name, col_name, alias)
        .or_else(|| criteria_switch::read_sql(table_name, col_name, alias))
        .or_else(|| last_collected::read_sql(table_name, col_name, alias))
}

/// Formats a column for a `SELECT` projection list (`({computed_sql}) AS "col"` or `alias."col"`).
pub fn select_column_sql(table_name: &str, col_name: &str, alias: &str) -> Result<String, DbError> {
    let qcol = quote_ident(col_name)?;
    Ok(match computed_column_sql(table_name, col_name, alias) {
        Some(expr) => format!("({expr}) AS {qcol}"),
        None => format!("{alias}.{qcol}"),
    })
}

/// Formats a column for `WHERE`, `ORDER BY`, or `GROUP BY` (`({computed_sql})` or `alias."col"`).
pub fn column_expr_sql(table_name: &str, col_name: &str, alias: &str) -> Result<String, DbError> {
    let qcol = quote_ident(col_name)?;
    Ok(match computed_column_sql(table_name, col_name, alias) {
        Some(expr) => format!("({expr})"),
        None => format!("{alias}.{qcol}"),
    })
}

/// Validates and double-quotes a PostgreSQL identifier (`"col"`).
pub fn quote_ident(name: &str) -> Result<String, DbError> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(DbError::BadData("Empty SQL identifier.".to_string()));
    };
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(DbError::BadData(format!("Invalid SQL identifier: {name}")));
    }
    Ok(format!("\"{name}\""))
}

/// Validates a PostgreSQL UUID string, returning `400 BadData` on syntax error (Node's
/// `ObjectID.validateUUID`).
pub fn validate_uuid(raw: &str) -> Result<Uuid, DbError> {
    let trimmed = raw.trim();
    Uuid::parse_str(trimmed).map_err(|_| {
        DbError::BadData(format!(
            "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"{EXAMPLE_UUID}\").",
            refused_value(trimmed)
        ))
    })
}

/// Extracts and validates a UUID from a bare string or `{"_type": "ObjectID", "value": "..."}` wrapper.
pub fn extract_uuid(value: &Value) -> Result<Uuid, DbError> {
    match value {
        Value::String(s) => validate_uuid(s),
        Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
            let raw = map.get("value").and_then(Value::as_str).ok_or_else(|| {
                DbError::BadData(format!(
                    "Invalid ObjectID value. Expected a UUID such as {EXAMPLE_UUID}."
                ))
            })?;
            validate_uuid(raw)
        }
        _ => Err(DbError::BadData(format!(
            "Expected a UUID string or ObjectID, such as {EXAMPLE_UUID}."
        ))),
    }
}

/// Single-pass glob-to-LIKE translator (`* -> %`, `? -> _`, literal `%`, `_`, `\`, `\*`, `\?`, `\\`).
pub fn glob_to_like_pattern(glob: &str) -> String {
    let mut out = String::with_capacity(glob.len() + 4);
    let mut chars = glob.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                None => out.push_str(r"\\"),
                Some(escaped) => push_escaped_like_char(&mut out, escaped),
            },
            '*' => out.push('%'),
            '?' => out.push('_'),
            other => push_escaped_like_char(&mut out, other),
        }
    }
    out
}

/// Escapes `%`, `_`, and `\` so `ILIKE ... ESCAPE '\'` matches literal text.
pub fn escape_like_literal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for ch in raw.chars() {
        push_escaped_like_char(&mut out, ch);
    }
    out
}

fn push_escaped_like_char(out: &mut String, ch: char) {
    match ch {
        '\\' => out.push_str(r"\\"),
        '%' => out.push_str(r"\%"),
        '_' => out.push_str(r"\_"),
        _ => out.push(ch),
    }
}

/// Result of inspecting a query object for retired columns (`deletedByUserId`, `deletedByUser`).
#[derive(Debug, Clone, PartialEq)]
pub struct RetiredQuerySanitization {
    /// Query object with retired columns removed.
    pub query: Map<String, Value>,
    /// `true` when a retired column predicate can never match an always-NULL column.
    pub matches_nothing: bool,
}

/// Returns `true` when a filter value matches a permanently NULL column.
pub fn holds_for_empty_column(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => matches!(
            map.get("_type").and_then(Value::as_str),
            Some(
                "IsNull"
                    | "EqualToOrNull"
                    | "NotEqualOrNull"
                    | "GreaterThanOrNull"
                    | "LessThanOrNull"
                    | "IncludesNoneOrNull"
                    | "NotContains"
                    | "NotWildcard"
            )
        ),
        _ => false,
    }
}

/// Strips retired columns from `query` (including 1-level nested relation filters).
pub fn sanitize_retired_query(
    table: &PgTableDescriptor,
    query: &Map<String, Value>,
) -> RetiredQuerySanitization {
    let mut cleaned = Map::new();
    let mut matches_nothing = false;

    for (key, val) in query {
        if is_retired_column(table, key) {
            if !holds_for_empty_column(val) {
                matches_nothing = true;
            }
            continue;
        }
        if let Some(rel) = find_relation(table, key) {
            if let (Some(target), Some(nested)) = (target_table_of(rel), val.as_object()) {
                if nested.get("_type").is_none() {
                    let sub = sanitize_retired_query(target, nested);
                    if sub.matches_nothing {
                        matches_nothing = true;
                    }
                    if !sub.query.is_empty() {
                        cleaned.insert(key.clone(), Value::Object(sub.query));
                    }
                    continue;
                }
            }
        }
        cleaned.insert(key.clone(), val.clone());
    }

    RetiredQuerySanitization {
        query: cleaned,
        matches_nothing,
    }
}

/// Strips retired columns from `select`, returning the sanitized map and the retired names removed.
pub fn sanitize_retired_select(
    table: &PgTableDescriptor,
    select: &Map<String, Value>,
) -> (Map<String, Value>, Vec<String>) {
    let mut cleaned = Map::new();
    let mut retired = Vec::new();
    for (k, v) in select {
        if is_retired_column(table, k) {
            retired.push(k.clone());
        } else {
            cleaned.insert(k.clone(), v.clone());
        }
    }
    (cleaned, retired)
}

/// Strips retired columns from `sort` (including 1-level relation sorts).
pub fn sanitize_retired_sort(
    table: &PgTableDescriptor,
    sort: &Map<String, Value>,
) -> Map<String, Value> {
    let mut cleaned = Map::new();
    for (k, v) in sort {
        if is_retired_column(table, k) {
            continue;
        }
        if let Some(rel) = find_relation(table, k) {
            if let (Some(target), Some(nested)) = (target_table_of(rel), v.as_object()) {
                let mut nested_clean = Map::new();
                for (nk, nv) in nested {
                    if !is_retired_column(target, nk) {
                        nested_clean.insert(nk.clone(), nv.clone());
                    }
                }
                if !nested_clean.is_empty() {
                    cleaned.insert(k.clone(), Value::Object(nested_clean));
                }
                continue;
            }
        }
        cleaned.insert(k.clone(), v.clone());
    }
    cleaned
}

/// Sanitized relation entry inside a `SelectPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedRelation {
    /// Relation property name on parent table.
    pub property_name: &'static str,
    /// `"many-to-one"` or `"many-to-many"`.
    pub relation_type: &'static str,
    /// Target table name.
    pub target_table: &'static str,
    /// Join column (for M2O).
    pub join_column: Option<&'static str>,
    /// Join table (for M2M).
    pub join_table: Option<&'static str>,
    /// Sanitized nested scalar columns selected on the target table.
    pub target_columns: Vec<String>,
}

/// Validated and normalized `SELECT` projection plan.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectPlan {
    /// Sanitized select map (always contains `"_id": true`; entity `true` coerced to `{"_id": true}`).
    pub select_map: Map<String, Value>,
    /// Scalar columns selected on the root table.
    pub scalar_columns: Vec<String>,
    /// Many-to-One relations selected.
    pub m2o_relations: Vec<SelectedRelation>,
    /// Many-to-Many relations selected.
    pub m2m_relations: Vec<SelectedRelation>,
    /// Retired columns stripped from `select` (caller backfills as `null` in responses).
    pub retired_columns: Vec<String>,
}

/// Whether a select reads what it names: `false` and `null` leave it out, anything else reads it.
/// The compiler, the permission checks and what is left out of the rows ask the same question, so
/// a column one of them reads is never one another takes for left out.
pub fn is_selected(selected: &Value) -> bool {
    !matches!(selected, Value::Null | Value::Bool(false))
}

/// Sanitizes and validates a `select` object against `table`:
/// - Strips retired columns into `retired_columns`
/// - Always includes `_id`
/// - Coerces relation `true` -> `{"_id": true}`
/// - Rejects relation nesting depth `>= 3`
///
/// No select at all (`None`) is every column of the row, which only OneUptime's own reads
/// ask for. A select that names nothing, or nothing a table still has, is the `_id` alone.
pub fn sanitize_select(
    table: &PgTableDescriptor,
    raw_select: Option<&Map<String, Value>>,
) -> Result<SelectPlan, DbError> {
    let empty = Map::new();
    let input = raw_select.unwrap_or(&empty);
    let (without_retired, retired_columns) = sanitize_retired_select(table, input);

    let mut select_map = Map::new();
    let mut scalar_set = BTreeSet::new();
    let mut m2o_relations = Vec::new();
    let mut m2m_relations = Vec::new();

    // Every table holds `_id` (BaseModel), and a read always returns it.
    scalar_set.insert("_id".to_string());
    select_map.insert("_id".to_string(), Value::Bool(true));

    if raw_select.is_none() {
        for col in table.columns() {
            scalar_set.insert(col.name.to_string());
            select_map.insert(col.name.to_string(), Value::Bool(true));
        }
    } else {
        for (key, val) in &without_retired {
            if !is_selected(val) {
                continue;
            }
            if let Some(rel) = find_relation(table, key) {
                let target = relation_target(rel)?;
                let (nested_map, target_cols) = sanitize_nested_select(target, val, 1)?;
                select_map.insert(key.clone(), Value::Object(nested_map));
                let entry = SelectedRelation {
                    property_name: rel.property_name,
                    relation_type: rel.relation_type,
                    target_table: rel.target_table,
                    join_column: rel.join_column,
                    join_table: rel.join_table,
                    target_columns: target_cols,
                };
                if rel.relation_type == "many-to-many" {
                    m2m_relations.push(entry);
                } else {
                    // The column holding the related row's id (every many-to-one has one).
                    scalar_set.extend(rel.join_column.map(str::to_string));
                    m2o_relations.push(entry);
                }
            } else if find_column(table, key).is_some() {
                if !matches!(val, Value::Bool(true)) {
                    return Err(DbError::BadData(format!(
                        "Scalar column '{key}' on '{}' must be selected with boolean true.",
                        table.table_name
                    )));
                }
                scalar_set.insert(key.clone());
                select_map.insert(key.clone(), Value::Bool(true));
            } else {
                return Err(no_such_field::select_refusal(table, key));
            }
        }
    }

    Ok(SelectPlan {
        select_map,
        scalar_columns: scalar_set.into_iter().collect(),
        m2o_relations,
        m2m_relations,
        retired_columns,
    })
}

fn sanitize_nested_select(
    target: &PgTableDescriptor,
    val: &Value,
    depth: usize,
) -> Result<(Map<String, Value>, Vec<String>), DbError> {
    if depth > MAX_SELECT_DEPTH {
        return Err(DbError::BadData(format!(
            "Select nesting depth {} exceeds maximum allowed depth of {}.",
            depth, MAX_SELECT_DEPTH
        )));
    }

    // Coerce relation: true -> { "_id": true }
    if val == &Value::Bool(true) {
        let mut map = Map::new();
        map.insert("_id".to_string(), Value::Bool(true));
        return Ok((map, vec!["_id".to_string()]));
    }

    let obj = val.as_object().ok_or_else(|| {
        DbError::BadData(format!(
            "Relation select for '{}' must be true or an object.",
            target.table_name
        ))
    })?;

    let mut out_map = Map::new();
    let mut cols = BTreeSet::new();
    cols.insert("_id".to_string());
    out_map.insert("_id".to_string(), Value::Bool(true));

    for (k, v) in obj {
        if !is_selected(v) {
            continue;
        }
        if is_retired_column(target, k) {
            return Err(DbError::BadData(format!(
                "Cannot select retired column '{k}' through relation '{}'.",
                target.table_name
            )));
        }
        if let Some(sub_rel) = find_relation(target, k) {
            let sub_target = relation_target(sub_rel)?;
            let (sub_map, _) = sanitize_nested_select(sub_target, v, depth + 1)?;
            out_map.insert(k.clone(), Value::Object(sub_map));
            if let Some(fk) = sub_rel.join_column {
                cols.insert(fk.to_string());
            }
        } else if find_column(target, k).is_some() {
            cols.insert(k.clone());
            out_map.insert(k.clone(), Value::Bool(true));
        } else {
            return Err(DbError::BadData(format!(
                "Unknown column '{k}' on related table '{}'.",
                target.table_name
            )));
        }
    }

    Ok((out_map, cols.into_iter().collect()))
}

/// Sort direction (`ASC` or `DESC`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDirection {
    /// Ascending (`1` / `"ASC"`).
    Asc,
    /// Descending (`-1` / `"DESC"`).
    Desc,
}

impl SortDirection {
    /// Parses a OneUptime wire sort value (`1`, `-1`, `"ASC"`, `"DESC"`).
    pub fn parse(val: &Value) -> Result<Self, DbError> {
        match val {
            Value::Number(n) if n.as_i64() == Some(1) => Ok(Self::Asc),
            Value::Number(n) if n.as_i64() == Some(-1) => Ok(Self::Desc),
            Value::String(s) => match s.trim().to_ascii_uppercase().as_str() {
                "ASC" | "1" => Ok(Self::Asc),
                "DESC" | "-1" => Ok(Self::Desc),
                _ => Err(DbError::BadData(format!(
                    "Invalid sort direction \"{s}\". Expected ASC, DESC, 1, or -1."
                ))),
            },
            _ => Err(DbError::BadData(
                "Invalid sort direction. Expected ASC, DESC, 1, or -1.".to_string(),
            )),
        }
    }

    /// SQL keyword.
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }

    /// The order a list people put in order is read in, its top first.
    pub(crate) const fn of_list(spec: ListOrderSpec) -> Self {
        if spec.descending {
            Self::Desc
        } else {
            Self::Asc
        }
    }

    /// The other way round.
    pub(crate) const fn reversed(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

/// Where a sort puts the records holding no value (`{ "direction": "DESC", "nulls": "LAST" }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortNulls {
    /// `NULLS FIRST`.
    First,
    /// `NULLS LAST`.
    Last,
}

impl SortNulls {
    /// SQL after the direction.
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::First => " NULLS FIRST",
            Self::Last => " NULLS LAST",
        }
    }
}

/// Single validated sort key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortItem {
    /// The relations of one record walked from the listed table to the column's own, in order:
    /// none for a column of the listed table, `["currentMonitorStatus"]` for a monitor's status.
    pub relations: Vec<String>,
    /// The column, of the table the relations reach.
    pub column: String,
    /// Sort direction.
    pub direction: SortDirection,
    /// Where the records holding no value go, when the sort says (`nulls`).
    pub nulls: Option<SortNulls>,
}

/// A field's order as TypeORM reads it as written (Node's `SortValidator.isFieldOrder`): a
/// direction, or `{ "direction", "nulls" }` holding nothing else, `nulls` "first" or "last" in
/// any case and the direction ascending when it is left out.
fn parse_field_order(order: &Value) -> Result<(SortDirection, Option<SortNulls>), DbError> {
    let Some(fields) = order.as_object() else {
        return Ok((SortDirection::parse(order)?, None));
    };
    let refuse = || {
        DbError::BadData(
            "Invalid sort direction. Expected ASC, DESC, 1, or -1, or { \"direction\": \"DESC\", \"nulls\": \"LAST\" } to say where records with no value go.".to_string(),
        )
    };
    if fields
        .keys()
        .any(|key| key != "direction" && key != "nulls")
    {
        return Err(refuse());
    }
    let direction = match fields.get("direction") {
        None | Some(Value::Null) => SortDirection::Asc,
        Some(direction) => SortDirection::parse(direction)?,
    };
    let nulls = match fields.get("nulls") {
        None | Some(Value::Null) => None,
        Some(Value::String(place)) if place.eq_ignore_ascii_case("first") => Some(SortNulls::First),
        Some(Value::String(place)) if place.eq_ignore_ascii_case("last") => Some(SortNulls::Last),
        Some(_) => return Err(refuse()),
    };
    Ok((direction, nulls))
}

/// One field of a sort, with the fields of the related records it orders by (Node's
/// `SortValidator.checkLevel`): a column with its order, or a relation of one record with an
/// object of that record's own fields, to any depth. A relation of many records orders nothing:
/// each record holds a list of them, which has no one value.
fn push_sort_items(
    listed: &PgTableDescriptor,
    table: &PgTableDescriptor,
    relations: &[String],
    field: &str,
    order: &Value,
    props: &InteractionProps,
    items: &mut Vec<SortItem>,
) -> Result<(), DbError> {
    let path = || {
        relations
            .iter()
            .map(String::as_str)
            .chain([field])
            .collect::<Vec<_>>()
            .join(".")
    };
    if find_column(table, field).is_some() {
        let (direction, nulls) = parse_field_order(order)?;
        items.push(SortItem {
            relations: relations.to_vec(),
            column: field.to_string(),
            direction,
            nulls,
        });
        return Ok(());
    }
    let Some(rel) = find_relation(table, field) else {
        return Err(no_such_field::sort_refusal(
            listed, table, relations, field, props,
        ));
    };
    let target = target_table_of(rel);
    let (Some(target), "many-to-one", Some(_)) = (target, rel.relation_type, rel.join_column)
    else {
        return Err(DbError::BadData(format!(
            "{} cannot be sorted by \"{}\": it holds a list of {} for each {}, and a list of records cannot order a list, as it has no one value to sort by. Sort by a field that holds one value, as in {{ \"createdAt\": \"DESC\" }}.",
            listed.plural_name,
            path(),
            target.map_or("records", |target| target.plural_name),
            table.singular_name
        )));
    };
    let Some(fields) = order.as_object() else {
        return Err(no_such_field::related_record_sort_refusal(
            listed,
            &path(),
            target,
            order,
        ));
    };
    if relations.len() >= MAX_SORT_RELATION_DEPTH {
        return Err(DbError::BadData(format!(
            "Sort relation nesting cannot exceed {MAX_SORT_RELATION_DEPTH} levels (at \"{}\").",
            path()
        )));
    }
    let mut deeper = relations.to_vec();
    deeper.push(field.to_string());
    for (related_field, related_order) in fields {
        push_sort_items(
            listed,
            target,
            &deeper,
            related_field,
            related_order,
            props,
            items,
        )?;
    }
    Ok(())
}

/// The columns that hold one of a few words with an order of their own, the least first: a list is
/// sorted by a word's place in it, not by its letters, which put Low between High and Medium.
const WORDS_IN_ORDER: [(&str, &str, &str); 2] = [
    ("AIInsight", "severity", "'Low', 'Medium', 'High'"),
    (
        "IncidentPostmortemActionItem",
        "priority",
        "'Low', 'Medium', 'High'",
    ),
];

/// Column value expression for a leaf sort column on `alias` (either `t0` or a `LEFT JOIN`ed
/// `srtN` alias). When `via_left_join` is true, `WORDS_IN_ORDER` preserves `NULL` when the
/// `LEFT JOIN` did not match a row (`alias."_id" IS NULL`), matching a scalar subquery's `NULL`.
fn sort_leaf_value_sql(
    table: &PgTableDescriptor,
    alias: &str,
    column: &str,
    via_left_join: bool,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if via_left_join
        && table.table_name == crate::pending_invitee_profiles::USER_TABLE_NAME
        && crate::pending_invitee_profiles::COLUMNS_ORDERED_AS_SHOWN.contains(&column)
        && !crate::pending_invitee_profiles::sees_every_profile(props)
    {
        if let Some(reader) = crate::pending_invitee_profiles::profile_reader(props, None, None) {
            let preferred_project_id =
                crate::pending_invitee_profiles::reader_project_id(props, None, None);
            return crate::pending_invitee_profiles::ordered_value_sql(
                alias,
                column,
                reader,
                preferred_project_id,
                binder,
            );
        }
    }
    let value = column_expr_sql(table.table_name, column, alias)?;
    let words = WORDS_IN_ORDER
        .iter()
        .find(|(of, ordered, _)| *of == table.table_name && *ordered == column);
    Ok(match words {
        Some((_, _, words)) if via_left_join => format!(
            "CASE WHEN {alias}.\"_id\" IS NOT NULL THEN COALESCE(array_position(ARRAY[{words}], {value}::text), 0) END"
        ),
        Some((_, _, words)) => {
            format!("COALESCE(array_position(ARRAY[{words}], {value}::text), 0)")
        }
        None => value,
    })
}

/// Join/filter conditions for walking relation `rel_name` (`join_column`) from `table` (`alias`)
/// to `target` (`sub`) during a sort, including soft-delete filtering, record privacy, and where
/// the caller reads `read` there: the column ordered by, or the relation followed from there.
#[allow(clippy::too_many_arguments)]
fn sort_relation_conditions(
    table: &PgTableDescriptor,
    alias: &str,
    rel_name: &str,
    join_column: &str,
    target: &PgTableDescriptor,
    sub: &str,
    read: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Vec<String>, DbError> {
    let mut conditions = vec![format!(
        "{sub}.\"_id\" = {alias}.{}",
        quote_ident(join_column)?
    )];
    if find_column(target, "deletedAt").is_some() {
        conditions.push(format!("{sub}.\"deletedAt\" IS NULL"));
    }
    let mut held = crate::record_privacy::relation_conditions(table, rel_name, props, true);
    let read = Map::from_iter([(read.to_string(), Value::Bool(true))]);
    if props.is_multi_tenant_request
        && props.normalized_tenant_id().is_none()
        && !props.is_root
        && !props.is_master_admin
    {
        if let Some(expr) =
            multi_tenant_related_sort_condition(table, alias, target, sub, &read, props, binder)?
        {
            conditions.push(expr);
        }
    } else {
        held.extend(crate::related_columns::filter_conditions(
            target, &read, props, None,
        ));
    }
    for condition in &held {
        conditions.push(condition.compile(sub, binder)?);
    }
    Ok(conditions)
}

/// What a sort item orders by, as SQL: a column of the listed row, or of the record its
/// relations reach - each related record only while it is not deleted, as TypeORM joins one -
/// and through a relation, only a related record `props` sees and reads the column on: any other
/// holds no value to the order, so where a row falls says nothing about it.
fn sort_value_sql(
    table: &PgTableDescriptor,
    alias: &str,
    relations: &[String],
    column: &str,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let Some((first, rest)) = relations.split_first() else {
        return sort_leaf_value_sql(table, alias, column, false, props, binder);
    };
    let unknown = || {
        DbError::BadData(format!(
            "Unknown sort column '{first}' on '{}'.",
            table.table_name
        ))
    };
    let rel = find_relation(table, first).ok_or_else(unknown)?;
    let join_column = rel.join_column.ok_or_else(unknown)?;
    let target = relation_target(rel)?;
    let sub = binder.next_alias("srt");
    let value = if rest.is_empty() {
        sort_leaf_value_sql(target, &sub, column, true, props, binder)?
    } else {
        sort_value_sql(target, &sub, rest, column, props, binder)?
    };
    let conditions = sort_relation_conditions(
        table,
        alias,
        first,
        join_column,
        target,
        &sub,
        rest.first().map_or(column, String::as_str),
        props,
        binder,
    )?;
    Ok(format!(
        "(SELECT {value} FROM {} {sub} WHERE {})",
        quote_table_ident(target.table_name)?,
        conditions.join(" AND ")
    ))
}

/// Compiles a sort item by appending any needed `LEFT JOIN`s (deduplicated when identical reach
/// conditions apply) so PostgreSQL joins each related table once instead of running a correlated
/// scalar subquery per row.
#[allow(clippy::too_many_arguments)]
fn sort_item_with_joins(
    table: &PgTableDescriptor,
    alias: &str,
    item: &SortItem,
    props: &InteractionProps,
    binder: &mut ParamBinder,
    joins: &mut Vec<String>,
    joined_aliases: &mut HashMap<(String, String, Option<String>), String>,
) -> Result<String, DbError> {
    if item.relations.is_empty() {
        return sort_leaf_value_sql(table, alias, &item.column, false, props, binder);
    }
    let mut cur_table = table;
    let mut cur_alias = alias.to_string();
    for (idx, rel_name) in item.relations.iter().enumerate() {
        let unknown = || {
            DbError::BadData(format!(
                "Unknown sort column '{rel_name}' on '{}'.",
                cur_table.table_name
            ))
        };
        let rel = find_relation(cur_table, rel_name).ok_or_else(unknown)?;
        let join_column = rel.join_column.ok_or_else(unknown)?;
        let target = relation_target(rel)?;
        let read = item.relations.get(idx + 1).unwrap_or(&item.column);
        let reads = Map::from_iter([(read.clone(), Value::Bool(true))]);
        let held_by = crate::related_columns::needs_filter_conditions(target, &reads, props)
            .then(|| read.clone());
        let key = (cur_alias.clone(), rel_name.clone(), held_by);
        let next_alias = if let Some(existing) = joined_aliases.get(&key) {
            existing.clone()
        } else {
            if joins.len() >= MAX_SORT_JOINS {
                return Err(DbError::BadData(format!(
                    "Sort cannot join more than {MAX_SORT_JOINS} related tables."
                )));
            }
            let sub = binder.next_alias("srt");
            let conditions = sort_relation_conditions(
                cur_table,
                &cur_alias,
                rel_name,
                join_column,
                target,
                &sub,
                read,
                props,
                binder,
            )?;
            joins.push(format!(
                "LEFT JOIN {} {sub} ON {}",
                quote_table_ident(target.table_name)?,
                conditions.join(" AND ")
            ));
            joined_aliases.insert(key, sub.clone());
            sub
        };
        cur_table = target;
        cur_alias = next_alias;
    }
    sort_leaf_value_sql(cur_table, &cur_alias, &item.column, true, props, binder)
}

/// Evaluates related-column reach per authorized (non-SSO-awaited) project for a multi-tenant
/// relation `ORDER BY` subquery, scoping each project's reach to rows of that project.
fn multi_tenant_related_sort_condition(
    table: &PgTableDescriptor,
    alias: &str,
    target: &PgTableDescriptor,
    sub: &str,
    read: &Map<String, Value>,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    if !crate::related_columns::needs_filter_conditions(target, read, props) {
        return Ok(None);
    }
    let tenant_ref = if let Some(tc) = target.tenant_column {
        Some((sub, tc))
    } else {
        table.tenant_column.map(|tc| (alias, tc))
    };
    let Some((tenant_alias, tenant_col)) = tenant_ref else {
        let preds = crate::related_columns::filter_conditions(target, read, props, None);
        if preds.is_empty() {
            return Ok(None);
        }
        let mut compiled = Vec::with_capacity(preds.len());
        for pred in &preds {
            compiled.push(pred.compile(sub, binder)?);
        }
        return Ok(Some(compiled.join(" AND ")));
    };
    let quoted_tenant = quote_ident(tenant_col)?;
    let project_ids: BTreeSet<Uuid> = props
        .user_tenant_access_permission
        .iter()
        .filter(|(_, access)| !access.is_sso_sign_in_awaited)
        .filter_map(|(id, _)| Uuid::parse_str(id.trim()).ok())
        .collect();
    let mut branches = Vec::new();
    for pid in project_ids {
        let preds = crate::related_columns::filter_conditions(target, read, props, Some(pid));
        if preds.contains(&ScopePredicate::False) {
            continue;
        }
        let p_placeholder = binder.push(SqlParam::Uuid(pid));
        let mut parts = vec![format!(
            "{tenant_alias}.{quoted_tenant} = {p_placeholder}::uuid"
        )];
        for pred in &preds {
            parts.push(pred.compile(sub, binder)?);
        }
        if parts.len() == 1 {
            branches.push(parts.remove(0));
        } else {
            branches.push(format!("({})", parts.join(" AND ")));
        }
    }
    if branches.is_empty() {
        return Ok(Some("FALSE".to_string()));
    }
    Ok(Some(format!("({})", branches.join(" OR "))))
}

/// Validates and compiles `ORDER BY` clauses:
/// - Applies default sort (`@ListOrderColumn` / `NUMBERED_LIST_TABLES` or `createdAt DESC`)
/// - Always appends `"_id" ASC` deterministic tiebreaker
#[cfg(any(test, feature = "testkit"))]
pub fn compile_sort(
    table: &PgTableDescriptor,
    alias: &str,
    raw_sort: Option<&Map<String, Value>>,
) -> Result<(Vec<SortItem>, String), DbError> {
    compile_sort_with_order(table, alias, raw_sort, None)
}

/// Like [`compile_sort`], honoring `sort_keys` so multi-key JSON `sort` objects
/// (such as `{"order": "ASC", "createdAt": "ASC"}`) keep their wire key order
/// instead of `serde_json::Map`'s alphabetical `BTreeMap` order.
pub fn compile_sort_with_order(
    table: &PgTableDescriptor,
    alias: &str,
    raw_sort: Option<&Map<String, Value>>,
    sort_keys: Option<&[String]>,
) -> Result<(Vec<SortItem>, String), DbError> {
    let mut binder = ParamBinder::new();
    compile_sort_for(
        table,
        alias,
        raw_sort,
        sort_keys,
        &InteractionProps::root(),
        &mut binder,
    )
}

fn resolve_sort_items(
    table: &PgTableDescriptor,
    raw_sort: Option<&Map<String, Value>>,
    sort_keys: Option<&[String]>,
    props: &InteractionProps,
) -> Result<Vec<SortItem>, DbError> {
    let empty = Map::new();
    let cleaned = sanitize_retired_sort(table, raw_sort.unwrap_or(&empty));

    let mut items = Vec::new();
    if cleaned.is_empty() {
        if table.table_name == "Label" {
            items.push(SortItem {
                relations: Vec::new(),
                column: "name".to_string(),
                direction: SortDirection::Asc,
                nulls: None,
            });
        } else if let Some(spec) = list_order_spec(table.table_name) {
            // A movable list in its order: every one holds its order column.
            items.extend(find_column(table, spec.column).map(|_| SortItem {
                relations: Vec::new(),
                column: spec.column.to_string(),
                direction: SortDirection::of_list(spec),
                nulls: None,
            }));
        } else {
            // The newest first: every table holds `createdAt` (BaseModel).
            items.push(SortItem {
                relations: Vec::new(),
                column: "createdAt".to_string(),
                direction: SortDirection::Desc,
                nulls: None,
            });
        }
    } else {
        let mut ordered_entries: Vec<(&str, &Value)> = Vec::with_capacity(cleaned.len());
        if let Some(keys) = sort_keys {
            let mut seen: HashSet<&str> = HashSet::with_capacity(keys.len());
            for key in keys {
                if let Some((col_name, dir_val)) = cleaned.get_key_value(key.as_str()) {
                    if seen.insert(col_name.as_str()) {
                        ordered_entries.push((col_name.as_str(), dir_val));
                    }
                }
            }
            for (col_name, dir_val) in &cleaned {
                if !seen.contains(col_name.as_str()) {
                    ordered_entries.push((col_name.as_str(), dir_val));
                }
            }
        } else {
            for (col_name, dir_val) in &cleaned {
                ordered_entries.push((col_name.as_str(), dir_val));
            }
        }

        for (col_name, dir_val) in ordered_entries {
            push_sort_items(table, table, &[], col_name, dir_val, props, &mut items)?;
        }
    }
    if table.table_name == "Label" {
        sort_names_naturally(&mut items);
    }
    if let Some(spec) = list_order_spec(table.table_name) {
        sort_ties_as_listed(&mut items, spec);
    }

    // `_id` last, so that rows the sort ties keep one order (every table holds `_id`).
    if !items
        .iter()
        .any(|i| i.relations.is_empty() && i.column == "_id")
    {
        items.push(SortItem {
            relations: Vec::new(),
            column: "_id".to_string(),
            direction: SortDirection::Asc,
            nulls: None,
        });
    }
    Ok(items)
}

/// Like [`compile_sort_with_order`], for a read of `props`: an order through a relation reads only
/// the related records they see and read the column on, its parameters bound in `binder`.
pub fn compile_sort_for(
    table: &PgTableDescriptor,
    alias: &str,
    raw_sort: Option<&Map<String, Value>>,
    sort_keys: Option<&[String]>,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<(Vec<SortItem>, String), DbError> {
    let items = resolve_sort_items(table, raw_sort, sort_keys, props)?;
    let mut parts = Vec::with_capacity(items.len());
    for item in &items {
        let expr = sort_value_sql(table, alias, &item.relations, &item.column, props, binder)?;
        let nulls = item.nulls.map_or("", SortNulls::as_sql);
        parts.push(format!("{expr} {}{nulls}", item.direction.as_sql()));
    }
    Ok((items, parts.join(", ")))
}

/// Like [`compile_sort_for`], emitting `LEFT JOIN` clauses for relation sorts so `SELECT` queries
/// join each linked table once instead of running a correlated scalar subquery per row.
fn compile_sort_with_joins(
    table: &PgTableDescriptor,
    alias: &str,
    raw_sort: Option<&Map<String, Value>>,
    sort_keys: Option<&[String]>,
    props: &InteractionProps,
    binder: &mut ParamBinder,
) -> Result<(Vec<SortItem>, Vec<String>, String), DbError> {
    let items = resolve_sort_items(table, raw_sort, sort_keys, props)?;
    let mut joins = Vec::new();
    let mut joined_aliases = HashMap::new();
    let mut parts = Vec::with_capacity(items.len());
    for item in &items {
        let expr = sort_item_with_joins(
            table,
            alias,
            item,
            props,
            binder,
            &mut joins,
            &mut joined_aliases,
        )?;
        let nulls = item.nulls.map_or("", SortNulls::as_sql);
        parts.push(format!("{expr} {}{nulls}", item.direction.as_sql()));
    }
    Ok((items, joins, parts.join(", ")))
}

/// Puts two rows at one number of a list in the order the list shows them, for a sort that ends on
/// that number: from the list's top down, or from its end up where the number is read the other way
/// round, so that the first row read is the last one shown (Node's `getListOrderReadSort`). A sort
/// that names when a row was created, or its ID, says itself which of the two is first.
fn sort_ties_as_listed(items: &mut Vec<SortItem>, spec: ListOrderSpec) {
    let own = |item: &SortItem, column: &str| item.relations.is_empty() && item.column == column;
    let Some(number) = items.last().filter(|item| own(item, spec.column)) else {
        return;
    };
    let says_itself = |item: &SortItem| own(item, "createdAt") || own(item, "_id");
    if items.iter().any(says_itself) {
        return;
    }
    let direction = if number.direction == SortDirection::of_list(spec) {
        SortDirection::Asc
    } else {
        SortDirection::Desc
    };
    items.extend(spec.ties().iter().map(|column| SortItem {
        relations: Vec::new(),
        column: (*column).to_string(),
        direction,
        nulls: None,
    }));
}

/// Puts labels sorted by name in the order people read names in, "Env 2" before "Env 10": by the
/// key written with each name, before the name itself (Node's `getLabelListSort`).
fn sort_names_naturally(items: &mut Vec<SortItem>) {
    const KEY: &str = "nameSortKey";
    let own = |column: &str| {
        let is_own = move |item: &SortItem| item.relations.is_empty() && item.column == column;
        items.iter().position(is_own)
    };
    if let (Some(name), None) = (own("name"), own(KEY)) {
        let by_key = SortItem {
            column: KEY.to_string(),
            ..items[name].clone()
        };
        items.insert(name, by_key);
    }
}

/// Strategy chosen by `PagedFind` planner to avoid row multiplication and redundant queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindStrategy {
    /// Query pins `_id` to a single UUID and selects no M2M relations.
    SinglePrimaryKeyLookup,
    /// Flat scalar columns (plus optional M2O `LEFT JOIN`s) in a single SQL query.
    FlatSingleQuery,
    /// Exactly 1 M2M relation selected: 2-step ID paging + M2M hydration.
    TwoStepToManyPaging,
    /// 2+ M2M relations selected: paginated primary rows + independent read-apart batch per M2M.
    ReadApartMultiToMany,
}

/// Compiled `PagedFind` execution plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PagedFindPlan {
    /// Chosen execution strategy.
    pub strategy: FindStrategy,
    /// Primary SQL query (`SELECT ... FROM "Table" t0 ... ORDER BY ... LIMIT $l OFFSET $s`).
    pub primary_sql: CompiledSql,
    /// Sanitized `SelectPlan`.
    pub select_plan: SelectPlan,
    /// Validated `SortItem` list.
    pub sort_items: Vec<SortItem>,
}

/// Determines whether a query pins `_id` to a single UUID value.
pub fn single_pk_lookup_id(branches: &[ScopedQueryBranch]) -> Option<Uuid> {
    if branches.len() != 1 {
        return None;
    }
    let id_val = branches[0].query.get("_id")?;
    if let Ok(uuid) = extract_uuid(id_val) {
        return Some(uuid);
    }
    if let Some(map) = id_val.as_object() {
        if map.get("_type").and_then(Value::as_str) == Some("EqualTo") {
            return map.get("value").and_then(|v| extract_uuid(v).ok());
        }
    }
    None
}

/// Like [`compile_paged_find`], honoring wire-ordered `sort_keys` when provided.
#[allow(clippy::too_many_arguments)]
pub fn compile_paged_find_with_sort_keys(
    table: &PgTableDescriptor,
    branches: &[ScopedQueryBranch],
    raw_select: Option<&Map<String, Value>>,
    raw_sort: Option<&Map<String, Value>>,
    sort_keys: Option<&[String]>,
    skip: u64,
    limit: u32,
    props: &InteractionProps,
    include_deleted: bool,
) -> Result<PagedFindPlan, DbError> {
    let select_plan = sanitize_select(table, raw_select)?;

    let strategy = match select_plan.m2m_relations.len() {
        0 => {
            if single_pk_lookup_id(branches).is_some() && skip == 0 && limit == 1 {
                FindStrategy::SinglePrimaryKeyLookup
            } else {
                FindStrategy::FlatSingleQuery
            }
        }
        1 => FindStrategy::TwoStepToManyPaging,
        _ => FindStrategy::ReadApartMultiToMany,
    };

    let mut binder = ParamBinder::new();
    // One row by its id reads no order: its sort is checked, and binds nothing.
    let (sort_items, sort_joins, order_by_sql) = if strategy == FindStrategy::SinglePrimaryKeyLookup
    {
        let (items, order_by) = compile_sort_with_order(table, "t0", raw_sort, sort_keys)?;
        (items, Vec::new(), order_by)
    } else {
        compile_sort_with_joins(table, "t0", raw_sort, sort_keys, props, &mut binder)?
    };
    let q_table = quote_table_ident(table.table_name)?;

    let mut select_exprs = Vec::with_capacity(select_plan.scalar_columns.len());
    for col_name in &select_plan.scalar_columns {
        select_exprs.push(select_column_sql(table.table_name, col_name, "t0")?);
    }

    let where_sql =
        compile_branches_where(table, "t0", branches, props, include_deleted, &mut binder)?;
    let p_limit = binder.push(SqlParam::I64(i64::from(limit)));
    let p_offset = binder.push(SqlParam::I64(i64::try_from(skip).unwrap_or(i64::MAX)));

    let join_clause = if sort_joins.is_empty() {
        String::new()
    } else {
        format!(" {}", sort_joins.join(" "))
    };
    // Never empty: the sort always ends on `_id`.
    let order_clause = format!(" ORDER BY {order_by_sql}");

    let sql = if strategy == FindStrategy::SinglePrimaryKeyLookup {
        format!(
            "SELECT {} FROM {q_table} t0 WHERE {where_sql} LIMIT 1",
            select_exprs.join(", ")
        )
    } else {
        format!(
            "SELECT {} FROM {q_table} t0{join_clause} WHERE {where_sql}{order_clause} LIMIT {p_limit} OFFSET {p_offset}",
            select_exprs.join(", ")
        )
    };

    Ok(PagedFindPlan {
        strategy,
        primary_sql: CompiledSql {
            sql,
            params: binder.into_params(),
        },
        select_plan,
        sort_items,
    })
}

/// Compiles an exact or capped `COUNT(*)` query (`LIMIT up_to + 1` when `up_to` is provided).
pub fn compile_capped_count(
    table: &PgTableDescriptor,
    branches: &[ScopedQueryBranch],
    up_to: Option<u64>,
    props: &InteractionProps,
    include_deleted: bool,
) -> Result<CompiledSql, DbError> {
    let mut binder = ParamBinder::new();
    let q_table = quote_table_ident(table.table_name)?;
    let where_sql =
        compile_branches_where(table, "t0", branches, props, include_deleted, &mut binder)?;
    let sql = if let Some(cap) = up_to {
        if cap == 0 {
            return Err(DbError::BadData(
                "countUpTo must be at least 1.".to_string(),
            ));
        }
        let p_cap = binder.push(SqlParam::I64(
            i64::try_from(cap.saturating_add(1)).unwrap_or(i64::MAX),
        ));
        format!(
            "SELECT COUNT(*)::bigint AS \"count\" FROM (SELECT 1 FROM {q_table} t0 WHERE {where_sql} LIMIT {p_cap}) AS _capped"
        )
    } else {
        format!("SELECT COUNT(*)::bigint AS \"count\" FROM {q_table} t0 WHERE {where_sql}")
    };

    Ok(CompiledSql {
        sql,
        params: binder.into_params(),
    })
}

/// Refuses a grouped count by no column, or by more than it may name.
pub(crate) fn check_number_of_groups(group_by: &[String]) -> Result<(), DbError> {
    if group_by.is_empty() || group_by.len() > COUNT_BY_GROUP_MAX_COLUMNS {
        return Err(DbError::BadData(format!(
            "A grouped count names from 1 to {COUNT_BY_GROUP_MAX_COLUMNS} columns in groupBy."
        )));
    }
    Ok(())
}

/// Validates and compiles a `POST /<path>/count-by-group` SQL query
/// (`1..=3` groupable columns, `LIMIT 1001` to detect `hasMore`).
pub fn compile_count_by_group(
    table: &PgTableDescriptor,
    branches: &[ScopedQueryBranch],
    group_by: &[String],
    props: &InteractionProps,
    include_deleted: bool,
) -> Result<CompiledSql, DbError> {
    check_number_of_groups(group_by)?;
    let mut seen = BTreeSet::new();
    let mut select_group_cols = Vec::with_capacity(group_by.len());
    let mut group_by_cols = Vec::with_capacity(group_by.len());
    for col_name in group_by {
        let _ = quote_ident(col_name)?;
        if !seen.insert(col_name.as_str()) {
            return Err(DbError::BadData(format!(
                "The column \"{col_name}\" is named twice in groupBy. Name each column once."
            )));
        }
        let col = find_column(table, col_name).ok_or_else(|| {
            DbError::BadData(format!(
                "Unknown groupBy column '{col_name}' on '{}'.",
                table.table_name
            ))
        })?;
        if !is_count_by_group_column(col) {
            return Err(DbError::BadData(format!(
                "Column '{col_name}' on '{}' cannot be used in count-by-group.",
                table.table_name
            )));
        }
        select_group_cols.push(select_column_sql(table.table_name, col_name, "t0")?);
        group_by_cols.push(column_expr_sql(table.table_name, col_name, "t0")?);
    }

    let mut binder = ParamBinder::new();
    let q_table = quote_table_ident(table.table_name)?;
    let where_sql =
        compile_branches_where(table, "t0", branches, props, include_deleted, &mut binder)?;
    let p_limit = binder.push(SqlParam::I64((COUNT_BY_GROUP_MAX_GROUPS + 1) as i64));
    let select_csv = select_group_cols.join(", ");
    let group_csv = group_by_cols.join(", ");

    let sql = format!(
        "SELECT {select_csv}, COUNT(*)::bigint AS \"_count\" FROM {q_table} t0 WHERE {where_sql} GROUP BY {group_csv} ORDER BY \"_count\" DESC LIMIT {p_limit}"
    );

    Ok(CompiledSql {
        sql,
        params: binder.into_params(),
    })
}

/// Compiles a parameterized `INSERT` of `row` that hands back what `row` does not name: what the
/// database fills in, and what is worked out from the record on every read.
pub fn compile_insert(
    table: &PgTableDescriptor,
    row: &Map<String, Value>,
) -> Result<CompiledSql, DbError> {
    let q_table = quote_table_ident(table.table_name)?;
    let mut binder = ParamBinder::new();
    let mut cols = Vec::new();
    let mut placeholders = Vec::new();

    for (key, val) in row {
        let Some(col) = find_column(table, key) else {
            continue;
        };
        if is_virtual_column(table.table_name, col.name) {
            continue;
        }
        cols.push(quote_ident(col.name)?);
        placeholders.push(bind_column_value(col, val, &mut binder)?);
    }

    if cols.is_empty() {
        return Err(DbError::BadData(format!(
            "No writable columns provided for insert into '{}'.",
            table.table_name
        )));
    }

    let mut handed_back = vec![quote_ident("_id")?];
    for col in table.columns() {
        if is_virtual_column(table.table_name, col.name) || !row.contains_key(col.name) {
            handed_back.push(select_column_sql(table.table_name, col.name, "t0")?);
        }
    }

    let sql = format!(
        "INSERT INTO {q_table} AS t0 ({}) VALUES ({}) RETURNING {}",
        cols.join(", "),
        placeholders.join(", "),
        handed_back.join(", ")
    );
    Ok(CompiledSql {
        sql,
        params: binder.into_params(),
    })
}

/// Exact monotonic `updatedAt` SQL expression matching `DatabaseService.MONOTONIC_UPDATED_AT_SQL`.
pub const MONOTONIC_UPDATED_AT_SQL: &str = "GREATEST(date_trunc('milliseconds', clock_timestamp()), COALESCE(date_trunc('milliseconds', \"updatedAt\") + interval '1 millisecond', date_trunc('milliseconds', clock_timestamp())))";

/// Compiles a parameterized `UPDATE "Table" t0 SET ... WHERE ...` with monotonic `"updatedAt"`.
pub fn compile_update(
    table: &PgTableDescriptor,
    branches: &[ScopedQueryBranch],
    patch: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<CompiledSql, DbError> {
    compile_update_with_row_sql(table, branches, patch, &BTreeMap::new(), props)
}

/// Compiles a parameterized `UPDATE "Table" t0 SET ... WHERE ...` with monotonic `"updatedAt"`,
/// substituting server-supplied SQL expressions from `row_write_sql` (`DatabaseService.getRowWriteSql`)
/// in place of literal values for those columns.
pub fn compile_update_with_row_sql(
    table: &PgTableDescriptor,
    branches: &[ScopedQueryBranch],
    patch: &Map<String, Value>,
    row_write_sql: &BTreeMap<String, String>,
    props: &InteractionProps,
) -> Result<CompiledSql, DbError> {
    let q_table = quote_table_ident(table.table_name)?;
    let mut binder = ParamBinder::new();
    let mut sets = Vec::new();
    let with_switch =
        criteria_switch::with_switch_in_criteria(table.table_name, patch, row_write_sql);
    let row_write_sql = with_switch.as_ref().unwrap_or(row_write_sql);

    for (key, val) in patch {
        if key == "updatedAt"
            || row_write_sql
                .get(key)
                .is_some_and(|expr| !expr.trim().is_empty())
        {
            continue;
        }
        let Some(col) = find_column(table, key) else {
            continue;
        };
        if is_virtual_column(table.table_name, col.name) {
            continue;
        }
        let qcol = quote_ident(col.name)?;
        if falls_back_to_its_default(col) && unwrap_typed_wire_scalar(val)?.is_null() {
            sets.push(format!("{qcol} = DEFAULT"));
            continue;
        }
        let p = bind_column_value(col, val, &mut binder)?;
        sets.push(format!("{qcol} = {p}"));
    }

    for (key, expr) in row_write_sql {
        let expr = expr.trim();
        if key == "updatedAt" || expr.is_empty() {
            continue;
        }
        let Some(col) = find_column(table, key) else {
            continue;
        };
        if is_virtual_column(table.table_name, col.name) {
            continue;
        }
        let qcol = quote_ident(col.name)?;
        sets.push(format!("{qcol} = ({expr})"));
    }

    // Every table holds `updatedAt` and `version` (BaseModel): an update moves both on, as
    // TypeORM's @UpdateDateColumn and @VersionColumn do, so it always sets something.
    sets.push(format!("\"updatedAt\" = {MONOTONIC_UPDATED_AT_SQL}"));
    sets.push("\"version\" = COALESCE(\"version\", 1) + 1".to_string());

    let where_sql = compile_branches_where(table, "t0", branches, props, false, &mut binder)?;
    let sql = format!(
        "UPDATE {q_table} t0 SET {} WHERE {where_sql}",
        sets.join(", ")
    );
    Ok(CompiledSql {
        sql,
        params: binder.into_params(),
    })
}

/// Compiles a parameterized `DELETE FROM` statement matching Node's `DatabaseService`:
/// - `hard_delete == false` (`delete_by`): filters `"deletedAt" IS NULL` so already-soft-deleted
///   legacy rows are not matched, and deletes live rows outright (freeing non-partial unique
///   indexes and firing PostgreSQL `ON DELETE CASCADE` / `RESTRICT` constraints).
/// - `hard_delete == true` (`hard_delete_by`): purges rows regardless of `deletedAt`.
/// - The delete of a resource also writes down what limited who reads what is kept longer than its
///   row: its telemetry, a status page's announcements ([`crate::deleted_resource_limits`]).
pub fn compile_delete(
    table: &PgTableDescriptor,
    branches: &[ScopedQueryBranch],
    hard_delete: bool,
    props: &InteractionProps,
) -> Result<CompiledSql, DbError> {
    let q_table = quote_table_ident(table.table_name)?;
    let mut binder = ParamBinder::new();
    let where_sql = compile_branches_where(table, "t0", branches, props, hard_delete, &mut binder)?;
    let delete = CompiledSql {
        sql: format!("DELETE FROM {q_table} t0 WHERE {where_sql}"),
        params: binder.into_params(),
    };
    deleted_resource_limits::noting(table, delete)
}

/// Compiles a parameterized M2M hydration batch read `SELECT "src", "dst" FROM "JoinTable" WHERE "src" = ANY($1::uuid[])`.
pub fn compile_m2m_batch_read(
    join_table: &str,
    src_col: &str,
    dst_col: &str,
    src_ids: &[Uuid],
) -> Result<CompiledSql, DbError> {
    let q_jt = quote_ident(join_table)?;
    let q_src = quote_ident(src_col)?;
    let q_dst = quote_ident(dst_col)?;
    let mut binder = ParamBinder::new();
    let p = binder.push(SqlParam::UuidArray(src_ids.to_vec()));
    Ok(CompiledSql {
        sql: format!("SELECT {q_src}, {q_dst} FROM {q_jt} WHERE {q_src} = ANY({p}::uuid[])"),
        params: binder.into_params(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{UserPermission, UserTenantAccessPermission, UserType};
    use ou_schema_ir::find_pg_table;
    use serde_json::json;

    /// Compiles a complete `PagedFind` query plan.
    #[allow(clippy::too_many_arguments)]
    fn compile_paged_find(
        table: &PgTableDescriptor,
        branches: &[ScopedQueryBranch],
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        skip: u64,
        limit: u32,
        props: &InteractionProps,
        include_deleted: bool,
    ) -> Result<PagedFindPlan, DbError> {
        compile_paged_find_with_sort_keys(
            table,
            branches,
            raw_select,
            raw_sort,
            None,
            skip,
            limit,
            props,
            include_deleted,
        )
    }

    const U1: &str = "11111111-1111-4111-8111-111111111111";
    const U2: &str = "22222222-2222-4222-8222-222222222222";
    const U3: &str = "33333333-3333-4333-8333-333333333333";

    fn branch(val: Value) -> ScopedQueryBranch {
        ScopedQueryBranch {
            query: val.as_object().cloned().unwrap_or_default(),
            scope_predicates: Vec::new(),
        }
    }

    #[test]
    fn uuid_validation_glob_translation_and_identifiers() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(quote_ident("_id")?, "\"_id\"");
        assert!(quote_ident("").is_err());
        assert!(quote_ident("1bad").is_err());
        assert!(quote_ident("bad;DROP TABLE").is_err());

        assert_eq!(validate_uuid(U1)?.to_string(), U1);
        assert!(validate_uuid("not-a-uuid").is_err());
        assert_eq!(
            extract_uuid(&json!({"_type": "ObjectID", "value": U2}))?.to_string(),
            U2
        );
        assert!(extract_uuid(&json!({"_type": "ObjectID", "value": 123})).is_err());
        assert!(extract_uuid(&json!(42)).is_err());

        // Single-pass glob-to-LIKE translation
        assert_eq!(glob_to_like_pattern("api-*"), "api-%");
        assert_eq!(glob_to_like_pattern("a?c"), "a_c");
        assert_eq!(glob_to_like_pattern("100%_raw"), r"100\%\_raw");
        assert_eq!(glob_to_like_pattern(r"a\*b\?c\\d\"), r"a*b?c\\d\\");
        assert_eq!(escape_like_literal(r"a%b_c\d"), r"a\%b\_c\\d");
        Ok(())
    }

    /// A hook reads a flag as the write binds it: every spelling the binder takes for `false`
    /// is `false` to the hook too, and what the binder refuses is no flag at all.
    #[test]
    fn a_written_boolean_is_read_as_the_binder_binds_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let col = find_pg_table("TeamMember")
            .and_then(|table| crate::metadata::find_column(table, "hasAcceptedInvitation"))
            .ok_or("TeamMember.hasAcceptedInvitation is in the schema")?;
        for (raw, flag) in [
            (json!(false), Some(false)),
            (json!("false"), Some(false)),
            (json!(" No "), Some(false)),
            (json!(0), Some(false)),
            (json!(true), Some(true)),
            (json!("TRUE"), Some(true)),
            (json!("1"), Some(true)),
            (json!(1), Some(true)),
            (json!("on"), Some(true)),
            (json!("t"), Some(true)),
            (json!("off"), Some(false)),
            (json!(null), None),
            (json!("maybe"), None),
            (json!(2), None),
        ] {
            assert_eq!(written_boolean(&raw), flag, "{raw}");
            let mut binder = ParamBinder::new();
            let bound = bind_column_value(col, &raw, &mut binder);
            match flag {
                Some(flag) => {
                    bound?;
                    assert!(
                        matches!(binder.into_params().as_slice(), [SqlParam::Bool(b)] if *b == flag),
                        "{raw}"
                    );
                }
                None if raw.is_null() => {
                    bound?;
                }
                None => assert!(bound.is_err(), "{raw}"),
            }
        }
        Ok(())
    }

    #[test]
    fn all_scalar_operators_and_sql_injection_resistance() -> Result<(), Box<dyn std::error::Error>>
    {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let evil = "'; DROP TABLE \"Incident\"; --";

        let q = json!({
            "title": evil,
            "description": {"_type": "Search", "value": "50%_off"},
            "slug": {"_type": "StartsWith", "value": "prod_"},
            "rootCause": {"_type": "EndsWith", "value": "%err"},
            "remediationNotes": {"_type": "NotContains", "value": "secret"},
            "postmortemNote": {"_type": "Wildcard", "value": ["svc-*", "db-?"]},
            "postmortemAttachments": {"_type": "IsNull"},
            "incidentNumber": {"_type": "InBetween", "startValue": 1, "endValue": 10, "includesEnd": false},
            "isVisibleOnStatusPage": {"_type": "EqualTo", "value": true},
            "isOwnerNotifiedOfResourceCreation": {"_type": "EqualToOrNull", "value": false},
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": {"_type": "NotEqual", "value": true},
            "isCreatedAutomatically": {"_type": "NotEqualOrNull", "value": false},
            "declaredAt": {"_type": "GreaterThanOrEqual", "value": "2026-01-01T00:00:00Z"},
            "createdAt": {"_type": "LessThanOrNull", "value": "2026-12-31"},
            "updatedAt": {"_type": "GreaterThanOrNull", "value": "2026-01-01T00:00:00Z"},
            "projectId": {"_type": "Includes", "value": [U1, {"_type": "ObjectID", "value": U2}]},
            "currentIncidentStateId": {"_type": "IncludesNone", "value": [U3]},
            "incidentSeverityId": {"_type": "IncludesNoneOrNull", "value": [U3]},
            "createdByUserId": {"_type": "NotNull"}
        });

        let mut binder = ParamBinder::new();
        let sql = compile_branches_where(incident, "t0", &[branch(q)], &props, false, &mut binder)?;
        let params = binder.into_params();
        assert!(!sql.contains("DROP TABLE"));
        assert!(sql.contains("t0.\"deletedAt\" IS NULL"));
        assert!(sql.contains("ESCAPE '\\'"));
        assert!(sql.contains("t0.\"incidentNumber\" >= "));
        assert!(sql.contains(" AND t0.\"incidentNumber\" < "));
        assert!(params
            .iter()
            .any(|p| matches!(p, SqlParam::Text(s) if s == evil)));
        assert!(params
            .iter()
            .any(|p| matches!(p, SqlParam::Text(s) if s == "%50\\%\\_off%")));

        // Additional operators: GreaterThan, LessThan, LessThanOrEqual, NotWildcard, MultiSearch,
        // IncludesAll
        let q2 = json!({
            "incidentNumber": {"_type": "GreaterThan", "value": 5},
            "version": {"_type": "LessThan", "value": 9},
            "title": {"_type": "NotWildcard", "value": "tmp-*"},
            "slug": {"_type": "IncludesAll", "value": ["a"]},
            "_search": {"_type": "MultiSearch", "value": "outage", "fields": ["title", "description"]}
        });
        let mut b2 = ParamBinder::new();
        let sql2 = compile_branches_where(incident, "t0", &[branch(q2)], &props, true, &mut b2)?;
        assert!(sql2.contains("NOT ILIKE"));
        assert!(sql2.contains("CAST(t0.\"title\" AS TEXT) ILIKE"));

        // OnWatchlist / NotOnWatchlist must be rejected on PostgreSQL tables (#16526)
        for op_name in ["OnWatchlist", "NotOnWatchlist"] {
            let wl_q = json!({
                "description": {"_type": op_name, "value": U1}
            });
            let mut b_wl = ParamBinder::new();
            let err =
                compile_branches_where(incident, "t0", &[branch(wl_q)], &props, true, &mut b_wl)
                    .err()
                    .ok_or_else(|| format!("expected {op_name} to fail on PG"))?;
            assert_eq!(err.http_status(), 400);
            assert_eq!(
                err.to_string(),
                "A watchlist is matched only in a search of security events."
            );
        }

        // Wildcard limit (>50 patterns) refused with 400
        let too_many: Vec<String> = (0..51).map(|i| format!("p-{i}*")).collect();
        let mut b3 = ParamBinder::new();
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"title": {"_type": "Wildcard", "value": too_many}})
            )],
            &props,
            false,
            &mut b3
        )
        .is_err());

        // Empty wildcard & empty includes edge cases
        let mut b4 = ParamBinder::new();
        let s4 = compile_branches_where(
            incident,
            "t0",
            &[branch(json!({
                "title": {"_type": "Wildcard", "value": []},
                "slug": {"_type": "NotWildcard", "value": []},
                "projectId": {"_type": "Includes", "value": []},
                "currentIncidentStateId": {"_type": "IncludesNone", "value": []},
                "incidentSeverityId": {"_type": "IncludesAll", "value": []}
            }))],
            &props,
            true,
            &mut b4,
        )?;
        assert!(s4.contains("FALSE"));
        assert!(s4.contains("TRUE"));

        Ok(())
    }

    #[test]
    fn a_search_takes_a_number_by_its_digits_and_no_space_around_a_text(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let bound = |tag: &str, value: &Value| {
            let filter = match tag {
                "MultiSearch" => json!({
                    "_search": { "_type": tag, "value": value, "fields": ["title"] }
                }),
                _ => json!({ "title": { "_type": tag, "value": value } }),
            };
            let mut binder = ParamBinder::new();
            let root = InteractionProps::root();
            compile_branches_where(incident, "t0", &[branch(filter)], &root, false, &mut binder)?;
            Ok::<_, DbError>(binder.into_params())
        };
        for (tag, pattern) in [
            ("Search", "%104822%"),
            ("NotContains", "%104822%"),
            ("StartsWith", "104822%"),
            ("EndsWith", "%104822"),
            ("MultiSearch", "%104822%"),
        ] {
            let pattern = [SqlParam::Text(pattern.to_string())];
            for value in [
                json!(104822),
                json!(104822.0),
                json!("104822"),
                json!(" 104822\n"),
                json!({ "_type": "Name", "value": "104822 " }),
            ] {
                assert_eq!(bound(tag, &value)?, pattern, "{tag} {value}");
            }
            for value in [json!(true), json!([104822]), json!({ "name": "104822" })] {
                let refused = bound(tag, &value).err();
                let refused = refused.ok_or_else(|| format!("{tag} takes {value}"))?;
                assert_eq!(refused.http_status(), 400);
                assert_eq!(
                    refused.to_string(),
                    format!("{tag} takes a text or a number as its value.")
                );
            }
        }
        for tag in ["Wildcard", "NotWildcard"] {
            for value in [json!(" web-* "), json!([" web-*\t"])] {
                assert_eq!(
                    bound(tag, &value)?,
                    [SqlParam::Text("web-%".to_string())],
                    "{tag} {value}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn relations_owned_by_linked_to_filter_groups_and_jsonb(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let team = find_pg_table("Team").ok_or("Team")?;
        let mut props = InteractionProps::for_user(U1, Some(U2));
        props.user_team_ids = vec![U3.to_string()];

        // 1. M2O direct rewrite & nested EXISTS + M2M subqueries
        let rel_q = json!({
            "project": U2,
            "currentIncidentState": {"name": "Investigating"},
            "labels": {"_type": "Includes", "value": [U1, U2]},
            "monitors": {"_type": "IncludesAll", "value": [U1, U3]},
            "onCallDutyPolicies": {"_type": "IncludesNone", "value": [U2]},
            "hosts": {"_type": "IncludesAnyOfGroups", "value": [[U1], [U2, U3]]}
        });
        let mut b = ParamBinder::new();
        let sql = compile_branches_where(incident, "t0", &[branch(rel_q)], &props, false, &mut b)?;
        assert!(sql.contains("t0.\"projectId\" = $"));
        assert!(sql.contains("EXISTS (SELECT 1 FROM \"IncidentState\""));
        assert!(sql.contains("EXISTS (SELECT 1 FROM \"IncidentLabel\""));
        assert!(sql.contains("NOT EXISTS (SELECT 1 FROM \"IncidentOnCallDutyPolicy\""));

        // MultiSearch forbidden inside nested relation filter
        let bad_nested = json!({
            "currentIncidentState": {
                "_s": {"_type": "MultiSearch", "value": "x", "fields": ["name"]}
            }
        });
        let mut b_bad = ParamBinder::new();
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(bad_nested)],
            &props,
            false,
            &mut b_bad
        )
        .is_err());

        // 2. OwnedBy (AnyOf with me+myTeams, NoneOf, AnyOwner, NoOwner)
        for (mode, is_mine) in [
            ("AnyOf", true),
            ("NoneOf", true),
            ("AnyOwner", false),
            ("NoOwner", false),
        ] {
            let mut bo = ParamBinder::new();
            let osql = compile_branches_where(
                incident,
                "t0",
                &[branch(json!({
                    "owners": {"_type": "OwnedBy", "match": mode, "me": is_mine, "myTeams": is_mine, "userIds": [], "teamIds": []}
                }))],
                &props,
                false,
                &mut bo,
            )?;
            assert!(osql.contains("IncidentOwnerUser"));
            assert!(osql.contains("IncidentOwnerTeam"));
        }

        // 3. LinkedTo on Team.members (link table) & Incident.labels (M2M) & Incident.projectId
        let mut bl = ParamBinder::new();
        let lsql = compile_branches_where(
            team,
            "t0",
            &[branch(json!({
                "linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"members": [U1]}}
            }))],
            &props,
            false,
            &mut bl,
        )?;
        assert!(lsql.contains("TeamMember"));

        let mut bl2 = ParamBinder::new();
        let lsql2 = compile_branches_where(
            incident,
            "t0",
            &[branch(json!({
                "linkedTo": {"_type": "LinkedTo", "match": "NoneOf", "relations": {"labels": [U1], "projectId": [U2]}}
            }))],
            &props,
            false,
            &mut bl2,
        )?;
        assert!(lsql2.contains(" IS NOT TRUE)"));
        assert!(lsql2.contains("IncidentLabel"));
        assert!(lsql2.contains("t0.\"projectId\" = ANY("));

        // 4. FilterGroups (scalar-only; rejects nested relations & nested FilterGroups)
        let mut bfg = ParamBinder::new();
        let fgsql = compile_branches_where(
            incident,
            "t0",
            &[branch(json!({
                "filterGroups": {
                    "_type": "FilterGroups",
                    "match": "AnyOf",
                    "groups": [
                        {"title": "A"},
                        {"isVisibleOnStatusPage": true}
                    ]
                }
            }))],
            &props,
            false,
            &mut bfg,
        )?;
        assert!(fgsql.contains(" OR "));

        let mut bfg_bad = ParamBinder::new();
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(json!({
                "filterGroups": {
                    "_type": "FilterGroups",
                    "match": "AnyOf",
                    "groups": [{"labels": {"_type": "Includes", "value": [U1]}}]
                }
            }))],
            &props,
            false,
            &mut bfg_bad
        )
        .is_err());

        // 5. JSONB customFields with bound keys, scalar+array @>, guarded numeric ordering & limits
        let evil_key = "Team'; DROP TABLE \"Incident\"; --";
        let mut bj = ParamBinder::new();
        let jsql = compile_branches_where(
            incident,
            "t0",
            &[branch(json!({
                "customFields": {
                    evil_key: "Payments",
                    "score": {"_type": "GreaterThan", "value": 42},
                    "tier": {"_type": "NotEqual", "value": "free"},
                    "notes": {"_type": "Search", "value": "urgent"},
                    "env": {"_type": "Wildcard", "value": ["prod-*"]},
                    "tags": {"_type": "Includes", "value": ["a", "b"]},
                    "emptyField": {"_type": "IsNull"},
                    "presentField": {"_type": "NotNull"},
                    "rangeField": {"_type": "InBetween", "startValue": 1, "endValue": 5, "includesEnd": false}
                }
            }))],
            &props,
            false,
            &mut bj,
        )?;
        let jparams = bj.into_params();
        assert!(!jsql.contains("DROP TABLE"));
        assert!(jsql.contains("CAST($1 AS TEXT)") || jsql.contains("CAST($"));
        assert!(jsql.contains("@>"));
        assert!(jsql.contains("CAST((t0.\"customFields\" ->> CAST("));
        assert!(jparams
            .iter()
            .any(|p| matches!(p, SqlParam::Text(k) if k == evil_key)));

        // JSONB key count & length limits refused
        let mut too_many_keys = Map::new();
        for i in 0..=MAX_JSON_QUERY_KEYS {
            too_many_keys.insert(format!("k{i}"), json!("v"));
        }
        let mut bj_bad = ParamBinder::new();
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"customFields": Value::Object(too_many_keys)})
            )],
            &props,
            false,
            &mut bj_bad
        )
        .is_err());

        let mut bj_long = ParamBinder::new();
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"customFields": {"k".repeat(MAX_JSON_QUERY_KEY_LENGTH + 1): "v"}})
            )],
            &props,
            false,
            &mut bj_long
        )
        .is_err());

        Ok(())
    }

    #[test]
    fn select_sort_paged_find_capped_count_count_by_group_and_retired_columns(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let site_rule = find_pg_table("NetworkSiteAssignmentRule").ok_or("SiteRule")?;
        let props = InteractionProps::root();

        // Select sanitizer: includes _id, coerces relation true -> {_id: true}, strips retired, rejects depth >= 3
        let raw_sel = json!({
            "title": true,
            "project": true,
            "deletedByUserId": true,
            "labels": {"name": true}
        });
        let sp = sanitize_select(incident, raw_sel.as_object())?;
        assert!(sp.scalar_columns.contains(&"_id".to_string()));
        assert_eq!(sp.select_map["project"], json!({"_id": true}));
        assert_eq!(sp.retired_columns, vec!["deletedByUserId"]);
        assert_eq!(sp.m2m_relations.len(), 1);

        // Depth 3 rejected (Incident -> project -> reseller -> createdByUser)
        let depth3 = json!({
            "project": {
                "reseller": {
                    "createdByUser": {"email": true}
                }
            }
        });
        assert!(sanitize_select(incident, depth3.as_object()).is_err());

        // Sort: default createdAt DESC + _id ASC; a list that counts down -> priority DESC, the
        // older of two at one number first.
        let (_, inc_sort) = compile_sort(incident, "t0", None)?;
        assert_eq!(inc_sort, "t0.\"createdAt\" DESC, t0.\"_id\" ASC");
        let (_, rule_sort) = compile_sort(site_rule, "t0", None)?;
        assert_eq!(
            rule_sort,
            "t0.\"priority\" DESC, t0.\"createdAt\" ASC, t0.\"_id\" ASC"
        );
        let (_, custom_sort) = compile_sort(
            incident,
            "t0",
            json!({"title": 1, "deletedByUserId": -1}).as_object(),
        )?;
        assert_eq!(custom_sort, "t0.\"title\" ASC, t0.\"_id\" ASC");

        // PagedFind strategies: SinglePK, FlatSingleQuery, TwoStepToMany, ReadApartMultiToMany
        let pk_plan = compile_paged_find(
            incident,
            &[branch(json!({"_id": U1}))],
            json!({"title": true}).as_object(),
            None,
            0,
            1,
            &props,
            false,
        )?;
        assert_eq!(pk_plan.strategy, FindStrategy::SinglePrimaryKeyLookup);

        let flat_plan = compile_paged_find(
            incident,
            &[branch(json!({}))],
            json!({"title": true, "project": true}).as_object(),
            None,
            0,
            10,
            &props,
            false,
        )?;
        assert_eq!(flat_plan.strategy, FindStrategy::FlatSingleQuery);

        let two_step = compile_paged_find(
            incident,
            &[branch(json!({}))],
            json!({"title": true, "labels": true}).as_object(),
            None,
            0,
            10,
            &props,
            false,
        )?;
        assert_eq!(two_step.strategy, FindStrategy::TwoStepToManyPaging);

        let read_apart = compile_paged_find(
            incident,
            &[branch(json!({}))],
            json!({"title": true, "labels": true, "monitors": true}).as_object(),
            None,
            0,
            10,
            &props,
            false,
        )?;
        assert_eq!(read_apart.strategy, FindStrategy::ReadApartMultiToMany);

        // CappedCount
        let exact = compile_capped_count(incident, &[branch(json!({}))], None, &props, false)?;
        assert!(!exact.sql.contains("LIMIT"));
        let capped =
            compile_capped_count(incident, &[branch(json!({}))], Some(100), &props, false)?;
        assert!(capped.sql.contains("LIMIT $1"));
        assert_eq!(capped.params, vec![SqlParam::I64(101)]);
        assert!(
            compile_capped_count(incident, &[branch(json!({}))], Some(0), &props, false).is_err()
        );

        // CountByGroup
        let cbg = compile_count_by_group(
            incident,
            &[branch(json!({}))],
            &[
                "currentIncidentStateId".to_string(),
                "isVisibleOnStatusPage".to_string(),
            ],
            &props,
            false,
        )?;
        assert!(cbg.sql.contains("GROUP BY"));
        assert!(cbg.sql.contains("LIMIT $1"));
        assert_eq!(cbg.params, vec![SqlParam::I64(1001)]);
        // Forbidden: _id, 0 cols, 4 cols, duplicate col
        assert!(
            compile_count_by_group(incident, &[branch(json!({}))], &[], &props, false).is_err()
        );
        assert!(compile_count_by_group(
            incident,
            &[branch(json!({}))],
            &["_id".to_string()],
            &props,
            false
        )
        .is_err());
        assert!(compile_count_by_group(
            incident,
            &[branch(json!({}))],
            &[
                "currentIncidentStateId".to_string(),
                "currentIncidentStateId".to_string()
            ],
            &props,
            false
        )
        .is_err());

        // Retired columns in query: IsNull dropped (matches), EqualTo -> matches_nothing (FALSE)
        let r_ok = sanitize_retired_query(
            incident,
            json!({"deletedByUserId": {"_type": "IsNull"}, "title": "x"})
                .as_object()
                .ok_or("obj")?,
        );
        assert!(!r_ok.matches_nothing);
        assert!(!r_ok.query.contains_key("deletedByUserId"));

        let r_none = sanitize_retired_query(
            incident,
            json!({"deletedByUserId": U1}).as_object().ok_or("obj")?,
        );
        assert!(r_none.matches_nothing);

        // Insert / Update / Delete / M2M batch read
        let row = json!({"_id": U1, "projectId": U2, "title": "Outage"});
        let ins = compile_insert(incident, row.as_object().ok_or("obj")?)?;
        assert!(ins.sql.starts_with("INSERT INTO \"Incident\""));
        let patch = json!({"title": "Resolved"});
        let by_id = [branch(json!({"_id": U1}))];
        let upd = compile_update(incident, &by_id, patch.as_object().ok_or("obj")?, &props)?;
        assert!(upd.sql.contains("clock_timestamp()"));
        let del_live = compile_delete(incident, &[branch(json!({"_id": U1}))], false, &props)?;
        assert!(del_live.sql.starts_with("DELETE FROM \"Incident\""));
        assert!(del_live.sql.contains("\"deletedAt\" IS NULL"));
        assert!(del_live.sql.ends_with("RETURNING t0.\"_id\""));
        let del_hard = compile_delete(incident, &[branch(json!({"_id": U1}))], true, &props)?;
        assert!(del_hard.sql.starts_with("DELETE FROM \"Incident\""));
        assert!(!del_hard.sql.contains("\"deletedAt\" IS NULL"));
        // Of a service, telemetry is kept.
        let service = find_pg_table("Service").ok_or("missing Service")?;
        let of_service = compile_delete(service, &[branch(json!({"_id": U1}))], true, &props)?;
        assert!(of_service.sql.contains("DELETE FROM \"Service\" t0 WHERE"));
        assert!(of_service
            .sql
            .contains("INSERT INTO \"ou_deleted_resources\""));
        assert!(of_service
            .sql
            .ends_with("SELECT gone.\"id\" AS \"_id\" FROM gone"));
        let ids = [validate_uuid(U1)?];
        let m2m_read = compile_m2m_batch_read("IncidentLabel", "incidentId", "labelId", &ids)?;
        assert!(m2m_read.sql.contains("IncidentLabel"));

        Ok(())
    }

    #[test]
    fn exhaustive_query_matrix_all_operators_relations_jsonb_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let label = find_pg_table("Label").ok_or("Label")?;
        let slo = find_pg_table("ServiceLevelObjective").ok_or("SLO")?;
        let props = InteractionProps::for_user(U1, Some(U2));

        // 1. Multi-branch & empty-branch WHERE compilation + ScopePredicate::And / Or / empty / False
        let mut b = ParamBinder::new();
        assert_eq!(
            compile_branches_where(incident, "t0", &[], &props, false, &mut b)?,
            "FALSE"
        );
        let multi_sql = compile_branches_where(
            incident,
            "t0",
            &[
                branch(json!({"projectId": U1})),
                branch(json!({"projectId": U2})),
            ],
            &props,
            false,
            &mut b,
        )?;
        assert!(multi_sql.contains(" OR "));

        let mut sb = ParamBinder::new();
        assert_eq!(ScopePredicate::False.compile("t0", &mut sb)?, "FALSE");
        assert_eq!(ScopePredicate::Or(vec![]).compile("t0", &mut sb)?, "FALSE");
        assert_eq!(ScopePredicate::And(vec![]).compile("t0", &mut sb)?, "TRUE");
        let and_sql = ScopePredicate::And(vec![
            ScopePredicate::NotHasAnyLabel {
                join_table: "IncidentLabel".into(),
                source_fk: "incidentId".into(),
                target_fk: "labelId".into(),
                label_ids: vec![],
            },
            ScopePredicate::HasAnyLabel {
                join_table: "IncidentLabel".into(),
                source_fk: "incidentId".into(),
                target_fk: "labelId".into(),
                label_ids: vec![],
            },
            ScopePredicate::OwnedByGrant {
                owner_user_table: "IncidentOwnerUser".into(),
                owner_team_table: "IncidentOwnerTeam".into(),
                fk_column: "incidentId".into(),
                user_id: None,
                grant_team_ids: vec![],
            },
        ])
        .compile("t0", &mut sb)?;
        assert!(and_sql.contains("TRUE") && and_sql.contains("FALSE"));

        // 2. Retired columns inside nested relation queries & sorts + relation select refusal
        let nested_ret_q = sanitize_retired_query(
            incident,
            json!({"project": {"deletedByUserId": U1}})
                .as_object()
                .ok_or("obj")?,
        );
        assert!(nested_ret_q.matches_nothing);
        let nested_ret_ok = sanitize_retired_query(
            incident,
            json!({"project": {"deletedByUserId": null, "name": "Prod"}})
                .as_object()
                .ok_or("obj")?,
        );
        assert!(!nested_ret_ok.matches_nothing);
        assert!(nested_ret_ok.query["project"]
            .get("deletedByUserId")
            .is_none());

        let nested_ret_sort = sanitize_retired_sort(
            incident,
            json!({"project": {"deletedByUserId": "ASC", "name": "DESC"}, "title": "ASC"})
                .as_object()
                .ok_or("obj")?,
        );
        assert!(nested_ret_sort["project"].get("deletedByUserId").is_none());
        assert_eq!(nested_ret_sort["project"]["name"], json!("DESC"));

        // Retired column inside relation select rejected
        assert!(sanitize_select(
            incident,
            json!({"project": {"deletedByUserId": true}}).as_object()
        )
        .is_err());

        // Depth 2 select succeeds (Incident -> project -> reseller), false/null select keys skipped, invalid scalar/unknown rejected
        let d2 = sanitize_select(
            incident,
            json!({
                "title": true,
                "description": false,
                "slug": null,
                "project": {"name": true, "reseller": {"name": true}, "slug": false}
            })
            .as_object(),
        )?;
        assert_eq!(d2.select_map["project"]["reseller"]["name"], json!(true));
        assert!(sanitize_select(incident, json!({"title": "bad"}).as_object()).is_err());
        assert!(sanitize_select(incident, json!({"nonExistentCol": true}).as_object()).is_err());
        assert!(sanitize_select(incident, json!({"project": 123}).as_object()).is_err());
        assert!(
            sanitize_select(incident, json!({"project": {"noCol": true}}).as_object()).is_err()
        );

        // Sort direction variants & errors
        assert_eq!(SortDirection::parse(&json!(-1))?, SortDirection::Desc);
        assert_eq!(SortDirection::parse(&json!("ASC"))?, SortDirection::Asc);
        assert_eq!(SortDirection::parse(&json!("DESC"))?, SortDirection::Desc);
        assert_eq!(SortDirection::parse(&json!("1"))?, SortDirection::Asc);
        assert_eq!(SortDirection::parse(&json!("-1"))?, SortDirection::Desc);
        assert!(SortDirection::parse(&json!("SIDEWAYS")).is_err());
        assert!(SortDirection::parse(&json!(true)).is_err());
        assert!(compile_sort(incident, "t0", json!({"noCol": 1}).as_object()).is_err());

        // single_pk_lookup_id with EqualTo wrapper & multi-branch None
        assert_eq!(
            single_pk_lookup_id(&[branch(json!({"_id": {"_type": "EqualTo", "value": U1}}))]),
            Some(validate_uuid(U1)?)
        );
        assert_eq!(
            single_pk_lookup_id(&[branch(json!({})), branch(json!({}))]),
            None
        );

        // 3. M2M relation filter variants
        let m2m_cases = [
            json!({"labels": null}),
            json!({"labels": U1}),
            json!({"labels": [U1, U2]}),
            json!({"labels": []}),
            json!({"labels": {"_type": "ObjectID", "value": U1}}),
            json!({"labels": {"_type": "IsNull"}}),
            json!({"labels": {"_type": "NotNull"}}),
            json!({"labels": {"_type": "Includes", "value": []}}),
            json!({"labels": {"_type": "IncludesNone", "value": []}}),
            json!({"labels": {"_type": "IncludesNoneOrNull", "value": [U1]}}),
            json!({"labels": {"_type": "IncludesAll", "value": []}}),
            json!({"labels": {"_type": "IncludesAnyOfGroups", "value": [[]]}}),
            json!({"labels": {"name": "Prod"}}),
        ];
        for case in m2m_cases {
            let mut bm = ParamBinder::new();
            let s = compile_branches_where(incident, "t0", &[branch(case)], &props, true, &mut bm)?;
            assert!(!s.is_empty());
        }
        for bad_m2m in [
            json!({"labels": {"_type": "Search", "value": "x"}}),
            json!({"labels": 42}),
            json!({"labels": {"_type": "Includes", "value": "not-arr"}}),
            json!({"labels": {"_type": "IncludesNone", "value": "not-arr"}}),
            json!({"labels": {"_type": "IncludesAll", "value": "not-arr"}}),
            json!({"labels": {"_type": "IncludesAnyOfGroups", "value": "not-arr"}}),
            json!({"labels": {"_type": "IncludesAnyOfGroups", "value": ["not-inner-arr"]}}),
            json!({"labels": {"_type": "IncludesAnyOfGroups", "value": []}}),
        ] {
            let mut bm = ParamBinder::new();
            assert!(compile_branches_where(
                incident,
                "t0",
                &[branch(bad_m2m)],
                &props,
                true,
                &mut bm
            )
            .is_err());
        }

        // 4. OwnedBy / LinkedTo / FilterGroups / MultiSearch edge & error paths
        let mut bo = ParamBinder::new();
        assert!(compile_branches_where(
            label,
            "t0",
            &[branch(
                json!({"owners": {"_type": "OwnedBy", "match": "AnyOf"}})
            )],
            &props,
            true,
            &mut bo
        )
        .is_err());
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"owners": {"_type": "OwnedBy", "match": "Bad"}})
            )],
            &props,
            true,
            &mut bo
        )
        .is_err());
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"owners": {"_type": "OwnedBy", "userIds": "bad"}})
            )],
            &props,
            true,
            &mut bo
        )
        .is_err());
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"owners": {"_type": "OwnedBy", "teamIds": "bad"}})
            )],
            &props,
            true,
            &mut bo
        )
        .is_err());
        // A filter that names nothing is refused, and finds neither no record nor every one.
        for names_nothing in [
            json!({"owners": {"_type": "OwnedBy", "match": "AnyOf"}}),
            json!({"owners": {"_type": "OwnedBy", "match": "NoneOf"}}),
            json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {}}}),
            json!({"linkedTo": {"_type": "LinkedTo", "match": "NoneOf", "relations": {"labels": []}}}),
            json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{}]}}),
            json!({"filterGroups": {"_type": "FilterGroups", "match": "NoneOf", "groups": []}}),
        ] {
            let sent = [branch(names_nothing.clone())];
            let compiled = compile_branches_where(incident, "t0", &sent, &props, true, &mut bo);
            assert!(
                matches!(compiled, Err(DbError::BadData(_))),
                "{names_nothing}: {compiled:?}"
            );
        }

        let mut bl = ParamBinder::new();
        let l_col = compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"projectId": [U1]}}}),
            )],
            &props,
            true,
            &mut bl,
        )?;
        assert!(l_col.contains("projectId"));
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"linkedTo": {"_type": "LinkedTo", "match": "Bad", "relations": {}}})
            )],
            &props,
            true,
            &mut bl,
        )
        .is_err());
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"unknownRel": [U1]}}}))],
            &props,
            true,
            &mut bl,
        )
        .is_err());

        let mut bfg = ParamBinder::new();
        let fg_none = compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"filterGroups": {"_type": "FilterGroups", "match": "NoneOf", "groups": [{"title": "X"}]}}),
            )],
            &props,
            true,
            &mut bfg,
        )?;
        assert!(fg_none.ends_with(" IS NOT TRUE)"), "{fg_none}");
        for bad_fg in [
            json!({"filterGroups": {"_type": "FilterGroups", "match": "Bad", "groups": []}}),
            json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"owners": {"_type": "OwnedBy"}}]}}),
            json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"linkedTo": {"_type": "LinkedTo", "relations": {}}}]}}),
            json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"filterGroups": {"_type": "FilterGroups", "groups": []}}]}}),
        ] {
            let mut bf = ParamBinder::new();
            assert!(compile_branches_where(
                incident,
                "t0",
                &[branch(bad_fg)],
                &props,
                true,
                &mut bf
            )
            .is_err());
        }

        for bad_ms in [
            json!({"_s": {"_type": "MultiSearch", "value": "x", "fields": []}}),
            json!({"_s": {"_type": "MultiSearch", "value": "x", "fields": ["noSuchCol"]}}),
            json!({"_s": {"_type": "MultiSearch", "value": "x", "fields": [123]}}),
        ] {
            let mut bm = ParamBinder::new();
            assert!(compile_branches_where(
                incident,
                "t0",
                &[branch(bad_ms)],
                &props,
                true,
                &mut bm
            )
            .is_err());
        }

        // 5. All JSONB operators & limits
        let jsonb_all = json!({
            "customFields": {
                "a": null,
                "b": {"_type": "EqualTo", "value": "x"},
                "c": {"_type": "EqualToOrNull", "value": "y"},
                "d": {"_type": "NotEqualOrNull", "value": "z"},
                "e": {"_type": "GreaterThanOrEqual", "value": 10},
                "f": {"_type": "GreaterThanOrNull", "value": "2026-01-01"},
                "g": {"_type": "LessThan", "value": 5},
                "h": {"_type": "LessThanOrEqual", "value": 5},
                "i": {"_type": "LessThanOrNull", "value": 5},
                "j": {"_type": "StartsWith", "value": "pre"},
                "k": {"_type": "EndsWith", "value": "suf"},
                "l": {"_type": "NotContains", "value": "bad"},
                "m": {"_type": "NotWildcard", "value": ["a-*"]},
                "n": {"_type": "Wildcard", "value": []},
                "o": {"_type": "NotWildcard", "value": []},
                "p": {"_type": "IncludesNone", "value": ["v1"]},
                "q": {"_type": "IncludesNoneOrNull", "value": []},
                "r": {"_type": "IncludesAll", "value": ["v1", "v2"]},
                "s": {"_type": "Includes", "value": []}
            }
        });
        let mut bj = ParamBinder::new();
        let jsql =
            compile_branches_where(incident, "t0", &[branch(jsonb_all)], &props, true, &mut bj)?;
        assert!(jsql.contains("jsonb_array_elements_text"));
        assert_eq!(
            compile_branches_where(
                incident,
                "t0",
                &[branch(json!({"customFields": {}}))],
                &props,
                true,
                &mut bj
            )?,
            "(t0.\"customFields\" IS NULL OR t0.\"customFields\" = '{}')"
        );
        let too_many_vals: Vec<Value> = (0..=MAX_JSON_QUERY_VALUES_PER_KEY)
            .map(|i| json!(format!("v{i}")))
            .collect();
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(
                json!({"customFields": {"k": {"_type": "Includes", "value": too_many_vals}}})
            )],
            &props,
            true,
            &mut bj
        )
        .is_err());

        // 6. Scalar column coercion & validation
        let mut bs = ParamBinder::new();
        let s_coerced = compile_branches_where(
            incident,
            "t0",
            &[branch(json!({
                "isVisibleOnStatusPage": "yes",
                "isOwnerNotifiedOfResourceCreation": "no",
                "isCreatedAutomatically": 1,
                "enableReminders": 0,
                "incidentNumber": {"_type": "LessThanOrEqual", "value": "42"},
                "title": {"_type": "Name", "value": "Outage"},
                "slug": {"_type": "EqualTo", "value": null},
                "rootCause": {"_type": "EqualToOrNull", "value": null},
                "remediationNotes": {"_type": "NotEqual", "value": null}
            }))],
            &props,
            true,
            &mut bs,
        )?;
        assert!(s_coerced.contains("t0.\"slug\" IS NULL"));
        assert!(s_coerced.contains("t0.\"remediationNotes\" IS NOT NULL"));

        let mut bdec = ParamBinder::new();
        let dec_sql = compile_branches_where(
            slo,
            "t0",
            &[branch(json!({"targetPercentage": "99.95"}))],
            &props,
            true,
            &mut bdec,
        )?;
        assert!(dec_sql.contains("targetPercentage"));
        assert!(compile_branches_where(
            slo,
            "t0",
            &[branch(json!({"targetPercentage": "not-a-float"}))],
            &props,
            true,
            &mut bdec
        )
        .is_err());

        for bad_q in [
            json!({"isVisibleOnStatusPage": "maybe"}),
            json!({"isVisibleOnStatusPage": ["maybe"]}),
            json!({"incidentNumber": "not-an-int"}),
            json!({"declaredAt": "not-a-date"}),
            json!({"declaredAt": 12345}),
            json!({"incidentNumber": {"_type": "InBetween", "startValue": 1}}),
            json!({"incidentNumber": {"_type": "InBetween", "endValue": 2}}),
            json!({"unknownColumnXyz": "v"}),
        ] {
            let mut bx = ParamBinder::new();
            assert!(compile_branches_where(
                incident,
                "t0",
                &[branch(bad_q)],
                &props,
                true,
                &mut bx
            )
            .is_err());
        }
        assert!(compile_insert(incident, &Map::new()).is_err());
        assert!(compile_update(incident, &[branch(json!({}))], &Map::new(), &props).is_ok());
        let buf_wire = json!({"_type": "Buffer", "value": {"type": "Buffer", "data": [1, 2]}});
        assert_eq!(unwrap_typed_wire_scalar(&buf_wire)?, buf_wire);
        assert_eq!(value_to_plain_string("title", &json!(true))?, "true");
        assert_eq!(value_to_plain_string("title", &json!(42))?, "42");
        assert_eq!(
            value_to_plain_string("title", &json!([1])),
            Err(DbError::BadData(
                "Invalid value for column 'title'. Expected a scalar text, number, or boolean value."
                    .to_string()
            ))
        );

        Ok(())
    }

    fn where_sql(
        table: &PgTableDescriptor,
        query: Value,
        props: &InteractionProps,
    ) -> Result<String, DbError> {
        let mut b = ParamBinder::new();
        compile_branches_where(table, "t0", &[branch(query)], props, false, &mut b)
    }

    fn bad<T>(message: &str) -> Result<T, DbError> {
        Err(DbError::BadData(message.to_string()))
    }

    /// A typed wire object: `{"_type": tag, ...rest}`.
    fn typed(tag: &str, rest: Value) -> Value {
        let mut map = rest.as_object().cloned().unwrap_or_default();
        map.insert("_type".to_string(), json!(tag));
        Value::Object(map)
    }

    /// What the compiler counts on the schema for, and so does not check again: every table
    /// holds BaseModel's columns, every relation points at a table, and every relation is a
    /// many-to-many with a join table or a many-to-one with its join column.
    #[test]
    fn every_table_holds_what_the_compiler_counts_on() -> Result<(), Box<dyn std::error::Error>> {
        for table in ou_schema_ir::pg_tables() {
            for column in ["_id", "createdAt", "updatedAt", "deletedAt", "version"] {
                assert!(find_column(table, column).is_some(), "{}", table.table_name);
            }
            for rel in table.relations() {
                relation_target(rel)?;
                if rel.relation_type == "many-to-many" {
                    m2m_join_table(rel)?;
                } else {
                    assert_eq!(rel.relation_type, "many-to-one");
                    assert!(find_column(table, m2o_join_column(rel)?).is_some());
                }
            }
        }
        // Every movable list holds the column it is ordered by.
        for spec in crate::metadata::LIST_ORDER_SPECS {
            let table = find_pg_table(spec.table_name).ok_or(spec.table_name)?;
            assert!(
                find_column(table, spec.column).is_some(),
                "{}",
                spec.table_name
            );
        }
        Ok(())
    }

    #[test]
    fn a_relation_the_schema_cannot_hold_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let ghost = |relation_type, target_table, join_column, join_table| PgRelationDescriptor {
            property_name: "ghost",
            relation_type,
            target_table,
            join_column,
            join_table,
            nullable: true,
            on_delete: None,
            description: None,
            title: None,
            required: false,
            many_to_one_relation_column: None,
            server_owned: None,
            read_only: false,
            has_declared_access_control: false,
            create_perms: &[],
            read_perms: &[],
            update_perms: &[],
        };
        let filter = |rel: &PgRelationDescriptor, val: Value| {
            compile_relation_filter(incident, "t0", rel, &val, &props, &mut ParamBinder::new())
        };
        let (m2o, m2m) = ("many-to-one", "many-to-many");
        assert_eq!(
            filter(&ghost(m2o, "Project", None, None), json!(U1)),
            bad("Many-to-One relation 'ghost' has no join column.")
        );
        assert_eq!(
            filter(&ghost(m2o, "Project", Some("ghostId"), None), json!(U1)),
            bad("Missing FK column 'ghostId' on 'Incident'.")
        );
        let nowhere = "Unknown target table 'Nowhere' for relation 'ghost'.";
        let nested = json!({"name": "x"});
        assert_eq!(
            filter(
                &ghost(m2o, "Nowhere", Some("projectId"), None),
                nested.clone()
            ),
            bad(nowhere)
        );
        assert_eq!(
            filter(&ghost(m2m, "Label", None, None), json!(null)),
            bad("Many-to-Many relation 'ghost' has no join table.")
        );
        assert_eq!(
            filter(&ghost(m2m, "Nowhere", None, Some("IncidentLabel")), nested),
            bad(nowhere)
        );
        // A real relation given neither an id nor a filter of its own.
        assert_eq!(
            where_sql(incident, json!({"project": 5}), &props),
            bad("Invalid filter on relation 'project'.")
        );
        Ok(())
    }

    #[test]
    fn retired_relation_sorts_and_nested_selects() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        // A relation sort whose every key is retired sorts by nothing of it.
        let retired = json!({"project": {"deletedByUserId": 1}});
        let sort = sanitize_retired_sort(incident, retired.as_object().ok_or("sort")?);
        assert!(sort.is_empty());
        // A relation sorted by a direction, not by its columns, is kept, and refused later.
        let flat = json!({"project": 1});
        let sort = sanitize_retired_sort(incident, flat.as_object().ok_or("sort")?);
        assert_eq!(Value::Object(sort.clone()), flat);
        assert_eq!(
            compile_sort(incident, "t0", Some(&sort)),
            bad("Incidents cannot be sorted by \"project\" with 1: it is a related record (Project), and a related record sorts the list by one of its own fields. Send { \"project\": { \"name\": \"ASC\" } } to sort by its name, A to Z, or name another of its fields: _id, createdAt, updatedAt, name, alertInvestigationMinimumSeverityId, planName, resellerId, resellerPlanId, billingMarketplace.")
        );
        // Sorted by `_id` already: no second `_id` after it.
        let by_id = json!({"_id": -1});
        let (items, sql) = compile_sort(incident, "t0", by_id.as_object())?;
        assert_eq!(items.len(), 1);
        assert_eq!(sql, "t0.\"_id\" DESC");

        // A many-to-many relation selected through a many-to-one: no join column to read.
        let timeline = find_pg_table("IncidentStateTimeline").ok_or("timeline")?;
        let select = json!({"incident": {"title": true, "monitors": true}});
        let plan = sanitize_select(timeline, select.as_object())?;
        let incident_rel = plan.m2o_relations.first().ok_or("incident")?;
        assert_eq!(incident_rel.target_columns, ["_id", "title"]);
        assert_eq!(
            plan.select_map.get("incident"),
            Some(&json!({"_id": true, "title": true, "monitors": {"_id": true}}))
        );
        assert!(plan.scalar_columns.contains(&"incidentId".to_string()));
        Ok(())
    }

    #[test]
    fn composite_filters_are_told_by_their_type_under_their_key(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let mut props = InteractionProps::for_user(U1, Some(U2));
        props.user_team_ids = vec![U3.to_string()];
        let owned_by = |rest: Value| json!({"owners": typed("OwnedBy", rest)});
        let linked_to = |rest: Value| json!({"linkedTo": typed("LinkedTo", rest)});
        let groups = |rest: Value| json!({"filterGroups": typed("FilterGroups", rest)});

        // Each under its own key.
        let owned = where_sql(incident, owned_by(json!({"me": true})), &props)?;
        assert!(owned.contains("FROM \"IncidentOwnerUser\""));
        let linked = linked_to(json!({"relations": {"monitors": [U1]}}));
        assert!(where_sql(incident, linked, &props)?.contains("FROM \"IncidentMonitor\""));
        let grouped = groups(json!({"groups": [{"title": "x"}]}));
        assert!(where_sql(incident, grouped, &props)?.contains("t0.\"title\" = $"));

        // Under another key, refused as Node refuses it.
        for (filter, words) in [
            (
                owned_by(json!({"me": true})),
                "A filter by owners goes under \"owners\"",
            ),
            (
                linked_to(json!({"relations": {}})),
                "A filter by linked records goes under \"linkedTo\"",
            ),
            (
                groups(json!({"groups": []})),
                "A filter of several groups goes under \"filterGroups\"",
            ),
        ] {
            let moved = json!({"elsewhere": filter.as_object().and_then(|f| f.values().next())});
            let refused = format!("{words}, not \"elsewhere\".");
            assert_eq!(where_sql(incident, moved, &props), bad(&refused));
        }

        // A plain object under the key is no filter: a column no table holds.
        for key in ["owners", "linkedTo", "filterGroups"] {
            let plain = json!({key: {"groups": [{"title": "x"}], "me": true}});
            let refused = format!("Invalid column on Incident - {key}. Column does not exist.");
            assert_eq!(where_sql(incident, plain, &props), bad(&refused));
        }

        // Each refuses what is not its shape.
        assert_eq!(
            where_sql(incident, linked_to(json!({"match": "AnyOf"})), &props),
            bad(
                "\"linkedTo\" in the query names its relations, each with the IDs it should reach."
            )
        );
        assert_eq!(
            where_sql(
                incident,
                linked_to(json!({"relations": {"monitors": U1}})),
                &props
            ),
            bad("\"monitors\" of \"linkedTo\" in the query is a list of IDs.")
        );
        assert_eq!(
            where_sql(incident, groups(json!({"match": "AnyOf"})), &props),
            bad("\"filterGroups\" in the query holds at least one group of filters.")
        );
        assert_eq!(
            where_sql(incident, groups(json!({"groups": [5]})), &props),
            bad("Group 1 of \"filterGroups\" in the query is a filter: each column with what it must hold.")
        );
        let search = json!({"s": {"_type": "MultiSearch", "value": "x"}});
        assert_eq!(
            where_sql(incident, search, &props),
            bad("MultiSearch requires a 'fields' array.")
        );
        let search =
            json!({"s": {"_type": "MultiSearch", "value": "x", "fields": vec!["title"; 33]}});
        assert_eq!(
            where_sql(incident, search, &props),
            bad("MultiSearch cannot specify more than 32 fields.")
        );

        // One record is linked through the column of its id, and is not asked for by the name of
        // its relation, whose read is not the column's.
        let project = linked_to(json!({"relations": {"projectId": [U2]}}));
        assert!(where_sql(incident, project, &props)?.contains("t0.\"projectId\" = ANY($"));
        for name in ["project", "title"] {
            let refused = format!("\"{name}\" is not a relation \"linkedTo\" can filter Incidents by: a list of linked records (such as \"monitors\") or the ID of one (such as \"monitorId\").");
            let named = linked_to(json!({"relations": {name: [U2]}}));
            assert_eq!(where_sql(incident, named, &props), bad(&refused));
        }

        // Me and my teams, named by their IDs too, are each asked for once.
        let mut b = ParamBinder::new();
        let twice = json!({"me": true, "userIds": [U1], "myTeams": true, "teamIds": [U3]});
        let twice = twice.as_object().ok_or("owners")?;
        let compiled = compile_owned_by(incident, "t0", twice, &props, &mut b);
        assert!(compiled.is_ok(), "{compiled:?}");
        let params = b.into_params();
        assert_eq!(params[0], SqlParam::UuidArray(vec![validate_uuid(U1)?]));
        assert_eq!(params[1], SqlParam::UuidArray(vec![validate_uuid(U3)?]));
        Ok(())
    }

    /// Node's `OwnedBy.withReader`: a key, a workflow and OneUptime itself are no person, so "my
    /// records" and "those of my teams" are nobody's, and are neither no record nor every one.
    #[test]
    fn me_and_my_teams_are_read_for_a_signed_in_person_alone(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const NO_PERSON: &str = "\"owners\" with me names the person asking, and this request is not made by a signed-in person (an API key is none). Name the people by their IDs, in userIds.";
        const NO_TEAMS: &str = "\"owners\" with myTeams names the teams the person asking is a member of in the project, and this request has none to read: it is not made by a signed-in person in one project. Name the teams by their IDs, in teamIds.";
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let person = InteractionProps {
            user_team_ids: vec![U3.to_string()],
            ..InteractionProps::for_user(U1, Some(U2))
        };
        let across_projects = InteractionProps {
            is_multi_tenant_request: true,
            ..InteractionProps::for_user(U1, None::<String>)
        };
        let admin = InteractionProps {
            tenant_id: Some(U2.to_string()),
            ..InteractionProps::master_admin(Some(U1))
        };
        let workflow = InteractionProps {
            user_type: UserType::Workflow,
            workflow_id: Some(U3.to_string()),
            tenant_id: Some(U2.to_string()),
            ..InteractionProps::public()
        };
        let key = InteractionProps::for_api_key(U2, U3, Some("CI"));
        let master_key = InteractionProps {
            api_key_name: Some("Master API Key".to_string()),
            ..admin.clone()
        };
        let own_run = InteractionProps::root();
        let (everybody, nobody) = ([true, true], [false, false]);
        for (who, props, [reads_me, reads_teams]) in [
            ("a person", &person, everybody),
            ("a server admin", &admin, everybody),
            (
                "somebody the server writes for",
                &person.on_behalf_of(),
                [true, false],
            ),
            ("a person across projects", &across_projects, [true, false]),
            ("a key", &key, nobody),
            ("a write for a key", &key.on_behalf_of(), nobody),
            ("the master key", &master_key, nobody),
            ("a workflow", &workflow, nobody),
            ("OneUptime", &own_run, nobody),
            ("a visitor", &InteractionProps::public(), nobody),
        ] {
            for matches in ["AnyOf", "NoneOf"] {
                for (switch, is_read, refusal) in [
                    ("me", reads_me, NO_PERSON),
                    ("myTeams", reads_teams, NO_TEAMS),
                ] {
                    // Also beside somebody named by an ID.
                    for beside in [json!([]), json!([U2])] {
                        let filter = json!({"match": matches, switch: true, "userIds": beside});
                        let filter = json!({"owners": typed("OwnedBy", filter)});
                        let compiled = where_sql(incident, filter.clone(), props);
                        if is_read {
                            assert!(compiled.is_ok(), "{who}: {filter}: {compiled:?}");
                        } else {
                            assert_eq!(compiled, bad(refusal), "{who}: {filter}");
                        }
                    }
                }
            }
        }

        // The teams of somebody in no team own nothing: any of them no record, none every one.
        let in_no_team = InteractionProps::for_user(U1, Some(U2));
        for (matches, holds) in [("AnyOf", "FALSE"), ("NoneOf", "TRUE")] {
            let filter = typed("OwnedBy", json!({"match": matches, "myTeams": true}));
            assert_eq!(
                where_sql(incident, json!({"owners": filter}), &in_no_team)?,
                format!("t0.\"deletedAt\" IS NULL AND {holds}")
            );
        }
        Ok(())
    }

    #[test]
    fn jsonb_and_scalar_operators_refuse_what_is_not_their_shape(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let json_key = |op: Value| json!({"customFields": {"tier": op}});

        // A json column: an operator on the whole column, and a value that is not an object.
        let not_null = json!({"customFields": {"_type": "NotNull"}});
        assert_eq!(
            where_sql(incident, not_null, &props)?,
            "t0.\"deletedAt\" IS NULL AND t0.\"customFields\" IS NOT NULL"
        );
        let mut b = ParamBinder::new();
        let whole = json!({"customFields": 5});
        let sql = compile_branches_where(incident, "t0", &[branch(whole)], &props, false, &mut b)?;
        assert_eq!(sql, "t0.\"deletedAt\" IS NULL AND t0.\"customFields\" = $1");
        assert_eq!(b.into_params(), vec![SqlParam::Json(json!(5))]);

        // A json key: what no operator reads is the json the key has in it.
        for op in [
            json!({"_type": "OnWatchlist", "value": U1}),
            json!({"_type": "NoSuchOperator"}),
            json!({"plain": "object"}),
        ] {
            assert_eq!(
                where_sql(incident, json_key(op), &props)?,
                "t0.\"deletedAt\" IS NULL AND (((t0.\"customFields\" -> CAST($1 AS TEXT)) @> CAST($2 AS JSONB)))"
            );
        }

        // A scalar column.
        let column = |op: Value| json!({"title": op});
        for (op, message) in [
            ("Includes", "Includes requires an array value."),
            ("IncludesAll", "IncludesAll requires an array value."),
            (
                "IncludesAnyOfGroups",
                "IncludesAnyOfGroups requires between 1 and 32 groups.",
            ),
            (
                "OnWatchlist",
                "A watchlist is matched only in a search of security events.",
            ),
            (
                "NotOnWatchlist",
                "A watchlist is matched only in a search of security events.",
            ),
        ] {
            let filter = column(json!({"_type": op, "value": 5}));
            assert_eq!(where_sql(incident, filter, &props), bad(message));
        }
        let not_a_group = column(json!({"_type": "IncludesAnyOfGroups", "value": [5]}));
        assert_eq!(
            where_sql(incident, not_a_group, &props),
            bad("IncludesAnyOfGroups requires arrays of at most 1000 ids.")
        );
        let groups = column(json!({"_type": "IncludesAnyOfGroups", "value": [["x", "y"], []]}));
        assert_eq!(
            where_sql(incident, groups, &props),
            bad("IncludesAnyOfGroups requires a many-to-many entity relation.")
        );
        for op in [
            json!({"_type": "NoSuchOperator"}),
            json!({"plain": "object"}),
        ] {
            assert_eq!(
                where_sql(incident, column(op), &props),
                bad(
                    "Invalid value for column 'title'. Expected a scalar text, number, or boolean value."
                )
            );
        }
        // A many-to-one relation that is null is its column that is null.
        assert_eq!(
            where_sql(incident, json!({"project": null}), &props)?,
            "t0.\"deletedAt\" IS NULL AND t0.\"projectId\" IS NULL"
        );
        Ok(())
    }

    #[test]
    fn values_are_bound_as_their_column_reads_them() -> Result<(), Box<dyn std::error::Error>> {
        let column_of = |sql_type: &str| {
            ou_schema_ir::pg_tables()
                .iter()
                .flat_map(|t| t.columns())
                .find(|c| c.sql_type == sql_type)
        };
        let decimal = column_of("decimal").ok_or("decimal")?;
        let integer = column_of("integer").ok_or("integer")?;
        let jsonb = column_of("jsonb").ok_or("jsonb")?;
        let mut b = ParamBinder::new();
        assert_eq!(
            bind_column_value(decimal, &json!(2.5), &mut b)?,
            "$1::numeric"
        );
        assert_eq!(bind_column_value(jsonb, &json!({"a": [1]}), &mut b)?, "$2");
        assert_eq!(bind_column_value(integer, &json!(null), &mut b)?, "$3");
        let wrapped_null = json!({"_type": "PositiveNumber", "value": null});
        assert_eq!(bind_column_value(decimal, &wrapped_null, &mut b)?, "$4");
        assert_eq!(
            bind_column_value(decimal, &json!(99.93055555555556), &mut b)?,
            "$5::numeric"
        );
        assert_eq!(
            b.into_params(),
            vec![
                SqlParam::Text("2.5".to_string()),
                SqlParam::Json(json!({"a": [1]})),
                SqlParam::NullI64,
                SqlParam::Null,
                SqlParam::Text("99.93055555555556".to_string()),
            ]
        );
        let mut b = ParamBinder::new();
        assert_eq!(
            bind_column_value(integer, &json!(true), &mut b),
            bad(&format!("{} must be a whole number.", integer.name))
        );
        assert_eq!(
            bind_column_value(decimal, &json!(true), &mut b),
            bad(&format!(
                "Invalid numeric value for column '{}'.",
                decimal.name
            ))
        );
        Ok(())
    }

    /// What a filter compares with is no value: refused for every column except jsonb in filters,
    /// refused when writing to any non-freeform column, and refused even on freeform text columns
    /// when it is a query operator or malformed typed wire envelope. Plain JSON objects and arrays
    /// written to freeform text columns serialize as JSON text, matching Node.
    #[test]
    fn a_condition_is_not_written_as_a_value() -> Result<(), Box<dyn std::error::Error>> {
        let operator_conditions = [
            json!({"_type": "NotNull"}),
            json!({"_type": "IsNull"}),
            json!({"_type": "NotEqual", "value": "x"}),
            json!({"_type": "Includes", "value": [U1]}),
            json!({"_type": "Search", "value": "x"}),
            json!({"_type": "ObjectID", "value": {"_type": "NotNull"}}),
            json!({"_type": "HashedString", "value": ["x"]}),
        ];
        let structured_values = [json!({"$ne": "x"}), json!({}), json!([U1])];
        let columns = ou_schema_ir::pg_tables().iter().flat_map(|t| t.columns());
        let kinds: BTreeMap<_, _> = columns.map(|column| (column.sql_type, column)).collect();
        assert!(kinds.len() > 6, "{:?}", kinds.keys());
        for (kind, column) in kinds.into_iter().filter(|(kind, _)| *kind != "jsonb") {
            for condition in operator_conditions.iter().chain(&structured_values) {
                let compared = bind_compared_value(column, condition, &mut ParamBinder::new());
                assert!(
                    matches!(compared, Err(DbError::BadData(ref msg)) if msg.contains(column.name)),
                    "filter {kind}.{}, {condition}: {compared:?}",
                    column.name
                );
            }
            for condition in &operator_conditions {
                let written = bind_column_value(column, condition, &mut ParamBinder::new());
                assert!(
                    matches!(written, Err(DbError::BadData(ref msg)) if msg.contains(column.name)),
                    "write operator {kind}.{}, {condition}: {written:?}",
                    column.name
                );
            }
            if !accepts_json_text_on_write(column) {
                for value in &structured_values {
                    let written = bind_column_value(column, value, &mut ParamBinder::new());
                    assert!(
                        matches!(written, Err(DbError::BadData(ref msg)) if msg.contains(column.name)),
                        "write non-text {kind}.{}, {value}: {written:?}",
                        column.name
                    );
                }
            }
        }

        // Typed/hashed/encrypted string columns still refuse objects and arrays on write, naming
        // the column.
        for (table_name, col_name) in [
            ("ProjectSMTPConfig", "fromEmail"),
            ("Label", "color"),
            ("Service", "runbookUrl"),
            ("User", "password"),
            ("Monitor", "incomingRequestSecretKey"),
        ] {
            let col = find_pg_table(table_name)
                .and_then(|table| find_column(table, col_name))
                .ok_or_else(|| format!("missing {table_name}.{col_name}"))?;
            for value in &structured_values {
                let written = bind_column_value(col, value, &mut ParamBinder::new());
                assert!(
                    matches!(written, Err(DbError::BadData(ref msg)) if msg.contains(col.name)),
                    "typed {table_name}.{col_name}, {value}: {written:?}"
                );
            }
        }

        // Freeform text/markdown columns serialize plain JSON objects and arrays as compact JSON
        // text on write, while filters on those same columns refuse them and name the column.
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let description = find_column(incident, "description").ok_or("Incident.description")?;
        let root_cause = find_column(incident, "rootCause").ok_or("Incident.rootCause")?;
        let payload = json!({"k": "v", "n": [1, null]});
        let list_payload = json!(["a", 2, null]);
        let mut binder = ParamBinder::new();
        assert_eq!(bind_column_value(description, &payload, &mut binder)?, "$1");
        assert_eq!(
            bind_column_value(root_cause, &list_payload, &mut binder)?,
            "$2"
        );
        assert_eq!(
            binder.into_params(),
            vec![
                SqlParam::Text(serde_json::to_string(&payload)?),
                SqlParam::Text(serde_json::to_string(&list_payload)?),
            ]
        );
        assert_eq!(
            bind_compared_value(description, &payload, &mut ParamBinder::new()),
            bad(
                "Invalid value for column 'description'. Expected a scalar text, number, or boolean value."
            )
        );
        Ok(())
    }

    #[test]
    fn plans_for_lookups_counts_and_updates() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        // An `_id` that is neither an id nor an EqualTo of one pins no row.
        assert_eq!(single_pk_lookup_id(&[branch(json!({"_id": 5}))]), None);
        let is_null = json!({"_id": {"_type": "IsNull"}});
        assert_eq!(single_pk_lookup_id(&[branch(is_null)]), None);
        // A count grouped by a column the table does not hold.
        assert_eq!(
            compile_count_by_group(
                incident,
                &[branch(json!({}))],
                &["nope".to_string()],
                &props,
                false
            ),
            bad("Unknown groupBy column 'nope' on 'Incident'.")
        );
        // An update of nothing still moves `updatedAt` and `version` on.
        let update = compile_update(incident, &[branch(json!({"_id": U1}))], &Map::new(), &props)?;
        assert!(update
            .sql
            .starts_with("UPDATE \"Incident\" t0 SET \"updatedAt\" = "));
        assert!(update
            .sql
            .contains("\"version\" = COALESCE(\"version\", 1) + 1 WHERE"));
        Ok(())
    }

    /// The rows of a model that takes its owners from another, as Node's `inOwnedRecords`
    /// narrows them by the key naming the record: a record owned by the caller or by a team of
    /// the grant, by live owner rows of the request's project alone where there is one; a
    /// record kept for the project; or, where such rows are the project's, none. With nothing
    /// to own a record by, no row.
    #[test]
    fn rows_owned_through_another_are_narrowed_by_the_key_naming_the_record() -> Result<(), DbError>
    {
        let (user, team, project) = (validate_uuid(U1)?, validate_uuid(U2)?, Uuid::nil());
        let monitor = OwnerTables {
            user_table: "MonitorOwnerUser".into(),
            team_table: "MonitorOwnerTeam".into(),
            fk_column: "monitorId".into(),
        };
        let owned = |column: &str, kinds: Vec<OwnerTables>, user_id, project_id| {
            ScopePredicate::InOwnedRecords {
                column: column.into(),
                kinds,
                user_id,
                grant_team_ids: vec![team],
                project_id,
                also_ids: Vec::new(),
                or_null: false,
            }
        };

        let mut binder = ParamBinder::new();
        let in_project = owned(
            "monitorId",
            vec![monitor.clone()],
            Some(user),
            Some(project),
        );
        assert_eq!(
            in_project.compile("t0", &mut binder)?,
            "t0.\"monitorId\" IN (SELECT io1.\"monitorId\" FROM \"MonitorOwnerUser\" io1 WHERE io1.\"deletedAt\" IS NULL AND io1.\"userId\" = $1 AND io1.\"projectId\" = $3 UNION ALL SELECT io2.\"monitorId\" FROM \"MonitorOwnerTeam\" io2 WHERE io2.\"deletedAt\" IS NULL AND io2.\"teamId\" = ANY($2::uuid[]) AND io2.\"projectId\" = $4)"
        );
        assert_eq!(
            binder.into_params(),
            vec![
                SqlParam::Uuid(user),
                SqlParam::UuidArray(vec![team]),
                SqlParam::Uuid(project),
                SqlParam::Uuid(project),
            ]
        );

        // No project: owner rows of every project. A key holding the project, or none.
        let mut binder = ParamBinder::new();
        let anywhere = owned("monitorId", vec![monitor.clone()], None, None);
        assert_eq!(
            anywhere.compile("t0", &mut binder)?,
            "t0.\"monitorId\" IN (SELECT io1.\"monitorId\" FROM \"MonitorOwnerTeam\" io1 WHERE io1.\"deletedAt\" IS NULL AND io1.\"teamId\" = ANY($1::uuid[]))"
        );
        // A grant of no team: the records the caller owns, alone.
        let mut binder = ParamBinder::new();
        let alone = ScopePredicate::InOwnedRecords {
            column: "monitorId".into(),
            kinds: vec![monitor.clone()],
            user_id: Some(user),
            grant_team_ids: Vec::new(),
            project_id: None,
            also_ids: Vec::new(),
            or_null: false,
        };
        assert_eq!(
            alone.compile("t0", &mut binder)?,
            "t0.\"monitorId\" IN (SELECT io1.\"monitorId\" FROM \"MonitorOwnerUser\" io1 WHERE io1.\"deletedAt\" IS NULL AND io1.\"userId\" = $1)"
        );
        let mut binder = ParamBinder::new();
        let grant_sql = ScopePredicate::OwnedByGrant {
            owner_user_table: "IncidentOwnerUser".into(),
            owner_team_table: "IncidentOwnerTeam".into(),
            fk_column: "incidentId".into(),
            user_id: Some(user),
            grant_team_ids: vec![team],
        }
        .compile("t0", &mut binder)?;
        assert_eq!(
            grant_sql,
            "t0.\"_id\" IN (SELECT ou1.\"incidentId\" FROM \"IncidentOwnerUser\" ou1 WHERE ou1.\"deletedAt\" IS NULL AND ou1.\"userId\" = $1 UNION ALL SELECT ot2.\"incidentId\" FROM \"IncidentOwnerTeam\" ot2 WHERE ot2.\"deletedAt\" IS NULL AND ot2.\"teamId\" = ANY($2::uuid[]))"
        );
        let kept = ScopePredicate::InOwnedRecords {
            column: "telemetryServiceId".into(),
            kinds: Vec::new(),
            user_id: Some(user),
            grant_team_ids: vec![team],
            project_id: Some(project),
            also_ids: vec![project],
            or_null: true,
        };
        let mut binder = ParamBinder::new();
        assert_eq!(
            kept.compile("t0", &mut binder)?,
            "(t0.\"telemetryServiceId\" = ANY($1::uuid[]) OR t0.\"telemetryServiceId\" IS NULL)"
        );

        // Nothing to own a record by: no row. A column that is no identifier: refused.
        let mut binder = ParamBinder::new();
        let unowned = owned("securityCaseId", Vec::new(), Some(user), Some(project));
        assert_eq!(unowned.compile("t0", &mut binder)?, "FALSE");
        let bad = owned("monitor id", vec![monitor], Some(user), None);
        assert!(matches!(
            bad.compile("t0", &mut binder),
            Err(DbError::BadData(_))
        ));
        Ok(())
    }

    /// A row read through a list of parents: on one live parent the join table lists that
    /// meets the condition - or on none that does.
    #[test]
    fn rows_read_through_a_list_of_parents_keep_to_the_parents_that_meet_the_condition(
    ) -> Result<(), DbError> {
        let label = Uuid::from_u128(7);
        let on_pages = |join_table: &str, on_one, is_live| ScopePredicate::ParentListReadable {
            join_table: join_table.into(),
            child_fk: "announcementId".into(),
            parent_fk: "statusPageId".into(),
            parent_table: "StatusPage".into(),
            parent_predicates: vec![ScopePredicate::HasAnyLabel {
                join_table: "StatusPageLabel".into(),
                source_fk: "statusPageId".into(),
                target_fk: "labelId".into(),
                label_ids: vec![label],
            }],
            on_one,
            is_live,
        };
        let through_pages = "EXISTS (SELECT 1 FROM \"AnnouncementStatusPage\" pl1 JOIN \"StatusPage\" pr2 ON pr2.\"_id\" = pl1.\"statusPageId\" WHERE pl1.\"announcementId\" = t0.\"_id\" AND pr2.\"deletedAt\" IS NULL AND EXISTS (SELECT 1 FROM \"StatusPageLabel\" lg3 WHERE lg3.\"statusPageId\" = pr2.\"_id\" AND lg3.\"labelId\" = ANY($1::uuid[])))";
        let mut binder = ParamBinder::new();
        let pages = "AnnouncementStatusPage";
        assert_eq!(
            on_pages(pages, true, true).compile("t0", &mut binder)?,
            through_pages
        );
        assert_eq!(binder.into_params(), vec![SqlParam::UuidArray(vec![label])]);
        let mut binder = ParamBinder::new();
        assert_eq!(
            on_pages(pages, false, true).compile("t0", &mut binder)?,
            format!("NOT {through_pages}")
        );
        // The labels of every page listed, a deleted one among them.
        let mut binder = ParamBinder::new();
        assert_eq!(
            on_pages(pages, false, false).compile("t0", &mut binder)?,
            format!("NOT {through_pages}").replace(" AND pr2.\"deletedAt\" IS NULL", "")
        );
        assert!(matches!(
            on_pages("Bad\"Table", true, true).compile("t0", &mut ParamBinder::new()),
            Err(DbError::BadData(_))
        ));
        Ok(())
    }

    #[test]
    fn bytea_columns_bind_buffer_and_base64_and_reject_malformed_values(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let file_table = find_pg_table("File").ok_or("File")?;
        let file_col = file_table
            .columns()
            .iter()
            .find(|c| c.name == "file")
            .ok_or("File.file")?;
        assert_eq!(file_col.sql_type, "bytea");

        // 1. JSONFunctions Buffer form -> SqlParam::Bytes
        let png_bytes: Vec<u8> = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        let buffer_wire = json!({
            "_type": "Buffer",
            "value": { "type": "Buffer", "data": [137, 80, 78, 71, 13, 10, 26, 10] }
        });
        let mut b = ParamBinder::new();
        assert_eq!(bind_column_value(file_col, &buffer_wire, &mut b)?, "$1");
        // 2. Standard base64 with padding, unpadded, whitespace-wrapped, URL-safe, and empty.
        assert_eq!(
            bind_column_value(file_col, &json!("iVBORw0KGgo="), &mut b)?,
            "$2"
        );
        assert_eq!(
            bind_column_value(file_col, &json!("SGVs\nbG8"), &mut b)?,
            "$3"
        );
        assert_eq!(bind_column_value(file_col, &json!(""), &mut b)?, "$4");
        let none = ou_wire::hold_bytes(&[]);
        assert_eq!(bind_column_value(file_col, &none, &mut b)?, "$5");
        assert_eq!(bind_column_value(file_col, &Value::Null, &mut b)?, "$6");
        assert_eq!(
            b.into_params(),
            vec![
                SqlParam::Bytes(png_bytes.clone()),
                SqlParam::Bytes(png_bytes.clone()),
                SqlParam::Bytes(b"Hello".to_vec()),
                SqlParam::Bytes(Vec::new()),
                SqlParam::Bytes(Vec::new()),
                SqlParam::Null,
            ]
        );

        // 3. Postgres row_to_json hex decoding round-trip.
        assert_eq!(decode_pg_bytea_hex("\\x89504e470d0a1a0a"), Some(png_bytes));
        assert_eq!(decode_pg_bytea_hex("\\x"), Some(Vec::new()));
        assert_eq!(decode_pg_bytea_hex("89504e47"), None);
        assert_eq!(decode_pg_bytea_hex("\\xzz"), None);

        // 4. Rejects out-of-range bytes, floats, wrong envelopes, non-base64 strings, scalars.
        let invalid_values = [
            json!(5),
            json!(true),
            json!([137, 80]),
            json!({ "type": "Buffer", "data": [137, 80] }),
            json!({ "_type": "Base64", "value": "iVBORw0KGgo=" }),
            json!({ "_type": "Buffer", "value": { "type": "Blob", "data": [137] } }),
            json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": [137, 256] } }),
            json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": [-1] } }),
            json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": [1.5] } }),
            json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": "iVBORw0KGgo=" } }),
            json!("not!valid@base64"),
            json!("A"),
            json!("AA="),
            json!("AA=A"),
        ];
        for bad_val in invalid_values {
            let mut binder = ParamBinder::new();
            assert!(
                matches!(
                    bind_column_value(file_col, &bad_val, &mut binder),
                    Err(DbError::BadData(_))
                ),
                "expected BadData for {bad_val}"
            );
        }
        Ok(())
    }

    #[test]
    fn virtual_columns_compile_to_sql_on_read_filter_sort_group_and_skip_writes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let props = InteractionProps::root();
        let unscoped = |query: Map<String, Value>| ScopedQueryBranch {
            query,
            scope_predicates: Vec::new(),
        };

        // 1. LlmProvider.hasAdditionalParams
        let llm = find_pg_table("LlmProvider").ok_or("LlmProvider")?;
        let sort_map = json!({ "hasAdditionalParams": "DESC" })
            .as_object()
            .cloned()
            .ok_or("obj")?;
        let plan = compile_paged_find(
            llm,
            &[unscoped(
                json!({ "hasAdditionalParams": true })
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
            )],
            None,
            Some(&sort_map),
            0,
            10,
            &props,
            false,
        )?;
        assert!(
            plan.primary_sql
                .sql
                .contains("COALESCE(t0.\"additionalParams\" NOT IN"),
            "{}",
            plan.primary_sql.sql
        );
        assert!(
            !plan.primary_sql.sql.contains("t0.\"hasAdditionalParams\""),
            "must never select non-existent physical column: {}",
            plan.primary_sql.sql
        );

        // 2. ExternalMcpServer.headerNames
        let mcp = find_pg_table("ExternalMcpServer").ok_or("ExternalMcpServer")?;
        let mcp_plan = compile_paged_find(
            mcp,
            &[unscoped(Map::new())],
            None,
            None,
            0,
            10,
            &props,
            false,
        )?;
        assert!(
            mcp_plan
                .primary_sql
                .sql
                .contains("jsonb_object_keys(t0.\"headers\")"),
            "{}",
            mcp_plan.primary_sql.sql
        );
        assert!(
            !mcp_plan.primary_sql.sql.contains("t0.\"headerNames\""),
            "{}",
            mcp_plan.primary_sql.sql
        );

        // 3. All 6 InventoryItem virtual columns work in SELECT, GROUP BY, and skip INSERT/UPDATE.
        let inv = find_pg_table("InventoryItem").ok_or("InventoryItem")?;
        let inv_plan = compile_paged_find(
            inv,
            &[unscoped(Map::new())],
            None,
            None,
            0,
            10,
            &props,
            false,
        )?;
        for vcol in [
            "inventoryStatus",
            "securityPatchStatus",
            "agentPermissionsStatus",
            "placementCluster",
            "placementHost",
            "placementDatacenter",
        ] {
            assert!(is_virtual_column("InventoryItem", vcol));
            assert!(
                !inv_plan.primary_sql.sql.contains(&format!("t0.\"{vcol}\"")),
                "must not select physical t0.\"{vcol}\": {}",
                inv_plan.primary_sql.sql
            );
            assert!(
                inv_plan.primary_sql.sql.contains(&format!("AS \"{vcol}\"")),
                "must alias computed \"{vcol}\": {}",
                inv_plan.primary_sql.sql
            );
        }

        let grouped = compile_count_by_group(
            inv,
            &[unscoped(Map::new())],
            &[
                "placementCluster".to_string(),
                "inventoryStatus".to_string(),
            ],
            &props,
            false,
        )?;
        assert!(
            !grouped.sql.contains("t0.\"placementCluster\"")
                && !grouped.sql.contains("t0.\"inventoryStatus\""),
            "{}",
            grouped.sql
        );

        let ins = compile_insert(
            inv,
            json!({
                "_id": Uuid::new_v4().to_string(),
                "entityKey": "k1",
                "inventoryStatus": "live",
                "placementCluster": "c1",
            })
            .as_object()
            .ok_or("obj")?,
        )?;
        // Worked out from the record, and handed back like the columns the row does not name.
        let (written, handed_back) = ins.sql.split_once(" RETURNING ").ok_or("nothing back")?;
        assert!(!written.contains("inventoryStatus"), "{written}");
        assert!(!written.contains("placementCluster"), "{written}");
        assert!(handed_back.contains(") AS \"inventoryStatus\""));
        assert!(handed_back.contains("t0.\"createdAt\""));
        assert!(!handed_back.contains("t0.\"entityKey\""));

        let upd = compile_update(
            inv,
            &[unscoped(Map::new())],
            json!({
                "name": "node-1",
                "inventoryStatus": "stale",
                "placementHost": "esx-1",
            })
            .as_object()
            .ok_or("obj")?,
            &props,
        )?;
        assert!(!upd.sql.contains("inventoryStatus"));
        assert!(!upd.sql.contains("placementHost"));
        Ok(())
    }

    /// `IncludesAnyOfGroups` on a many-to-many relation: a related record of each group, the
    /// groups ANDed and the ids of a group ORed, as Node's `QueryUtil` reads it.
    #[test]
    fn label_groups_need_a_label_of_each_group() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let compile = |groups: Value| -> Result<(String, Vec<SqlParam>), DbError> {
            let mut b = ParamBinder::new();
            let sql = compile_branches_where(
                incident,
                "t0",
                &[branch(
                    json!({ "labels": { "_type": "IncludesAnyOfGroups", "value": groups } }),
                )],
                &props,
                true,
                &mut b,
            )?;
            Ok((sql, b.into_params()))
        };
        let uuids = |ids: &[&str]| -> Result<SqlParam, uuid::Error> {
            Ok(SqlParam::UuidArray(
                ids.iter()
                    .map(|id| Uuid::parse_str(id))
                    .collect::<Result<_, _>>()?,
            ))
        };

        let (sql, params) = compile(json!([[U1], [U2, U3]]))?;
        let label_exists = "EXISTS (SELECT 1 FROM \"IncidentLabel\"";
        assert_eq!(sql.matches(label_exists).count(), 2, "{sql}");
        assert_eq!(sql.matches("::uuid[])").count(), 2, "{sql}");
        assert!(sql.contains(") AND EXISTS ("), "{sql}");
        assert!(!sql.contains(" OR "), "{sql}");
        assert_eq!(params, vec![uuids(&[U1])?, uuids(&[U2, U3])?]);

        // An id a group repeats is read once.
        let (_, params) = compile(json!([[U1, U1, U2]]))?;
        assert_eq!(params, vec![uuids(&[U1, U2])?]);

        // An empty group matches nothing, whatever the others match.
        let (sql, params) = compile(json!([[U1], []]))?;
        assert!(sql.contains(" AND FALSE)"), "{sql}");
        assert_eq!(params, vec![uuids(&[U1])?]);

        // Node's bounds, in Node's words.
        let refusal = |groups: Value| match compile(groups) {
            Err(DbError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        };
        let too_many: Vec<Value> = (0..33).map(|_| json!([U1])).collect();
        assert_eq!(
            refusal(json!(too_many)),
            "IncludesAnyOfGroups requires between 1 and 32 groups."
        );
        let crowded: Vec<String> = (0..1001).map(|_| U1.to_string()).collect();
        assert_eq!(
            refusal(json!([crowded])),
            "IncludesAnyOfGroups requires arrays of at most 1000 ids."
        );
        let full: Vec<Vec<String>> = (0..11)
            .map(|_| (0..1000).map(|_| U1.to_string()).collect())
            .collect();
        assert_eq!(
            refusal(json!(full)),
            "IncludesAnyOfGroups supports at most 10000 ids in total."
        );
        for id in [
            json!(""),
            json!(5),
            json!({"_type": "ObjectID", "value": U1}),
            json!("x".repeat(257)),
        ] {
            assert_eq!(
                refusal(json!([[id]])),
                "IncludesAnyOfGroups ids must be nonempty strings of at most 256 characters."
            );
        }
        // An id that is no UUID is refused as every id the relation compares is.
        assert!(refusal(json!([["not-a-uuid"]])).contains("not-a-uuid"));
        Ok(())
    }

    /// A sort through relations of one record by the related records' own fields, to any depth,
    /// and `{ direction, nulls }`, as TypeORM read them (#15417): each related record read only
    /// while it is not deleted.
    #[test]
    fn sorts_read_related_fields_and_where_empty_values_go(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let sort = json!({
            "currentIncidentState": {"order": "DESC"},
            "title": {"direction": "DESC", "nulls": "LAST"},
            "rootCause": {"nulls": "first"},
        });
        let keys: Vec<String> = ["currentIncidentState", "title", "rootCause"]
            .map(String::from)
            .to_vec();
        let (items, sql) = compile_sort_with_order(incident, "t0", sort.as_object(), Some(&keys))?;
        assert_eq!(
            items[0],
            SortItem {
                relations: vec!["currentIncidentState".to_string()],
                column: "order".to_string(),
                direction: SortDirection::Desc,
                nulls: None,
            }
        );
        assert_eq!(
            (items[1].direction, items[1].nulls),
            (SortDirection::Desc, Some(SortNulls::Last))
        );
        assert_eq!(
            (items[2].direction, items[2].nulls),
            (SortDirection::Asc, Some(SortNulls::First))
        );
        assert_eq!(
            sql,
            "(SELECT srt1.\"order\" FROM \"IncidentState\" srt1 WHERE srt1.\"_id\" = t0.\"currentIncidentStateId\" AND srt1.\"deletedAt\" IS NULL) DESC, t0.\"title\" DESC NULLS LAST, t0.\"rootCause\" ASC NULLS FIRST, t0.\"_id\" ASC"
        );

        // Through two relations: the incident a timeline entry is of, then its state.
        let timeline = find_pg_table("IncidentStateTimeline").ok_or("timeline")?;
        let nested = json!({"incident": {"currentIncidentState": {"order": "ASC"}}});
        let (items, sql) = compile_sort(timeline, "t0", nested.as_object())?;
        assert_eq!(items[0].relations, ["incident", "currentIncidentState"]);
        assert_eq!(
            sql,
            "(SELECT (SELECT srt2.\"order\" FROM \"IncidentState\" srt2 WHERE srt2.\"_id\" = srt1.\"currentIncidentStateId\" AND srt2.\"deletedAt\" IS NULL) FROM \"Incident\" srt1 WHERE srt1.\"_id\" = t0.\"incidentId\" AND srt1.\"deletedAt\" IS NULL) ASC, t0.\"_id\" ASC"
        );

        // What TypeORM could not read as written is refused, saying what to send.
        let refusal = |sort: Value| match compile_sort(incident, "t0", sort.as_object()) {
            Err(DbError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        };
        assert_eq!(
            refusal(json!({"labels": {"name": "ASC"}})),
            "Incidents cannot be sorted by \"labels\": it holds a list of Labels for each Incident, and a list of records cannot order a list, as it has no one value to sort by. Sort by a field that holds one value, as in { \"createdAt\": \"DESC\" }."
        );
        assert!(refusal(json!({"currentIncidentState": "DESC"})).starts_with(
            "Incidents cannot be sorted by \"currentIncidentState\" with \"DESC\": it is a related record"
        ));
        for order in [
            json!({"direction": "DESC", "nulls": "MIDDLE"}),
            json!({"direction": "DESC", "order": 1}),
            json!({"nulls": 5}),
        ] {
            let message = refusal(json!({ "title": order }));
            assert!(
                message.contains("{ \"direction\": \"DESC\", \"nulls\": \"LAST\" }"),
                "{message}"
            );
        }
        assert!(refusal(json!({"title": {"direction": "SIDEWAYS"}}))
            .starts_with("Invalid sort direction"));
        Ok(())
    }

    #[test]
    fn a_word_with_a_place_sorts_by_it_and_not_by_its_letters(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (table, column) in [
            ("AIInsight", "severity"),
            ("IncidentPostmortemActionItem", "priority"),
        ] {
            let table = find_pg_table(table).ok_or(table)?;
            let sort = json!({column: "DESC", "title": "ASC"});
            let keys = [column.to_string(), "title".to_string()];
            let (_, sql) = compile_sort_with_order(table, "t0", sort.as_object(), Some(&keys))?;
            assert_eq!(
                sql,
                format!("COALESCE(array_position(ARRAY['Low', 'Medium', 'High'], t0.\"{column}\"::text), 0) DESC, t0.\"title\" ASC, t0.\"_id\" ASC")
            );
        }
        Ok(())
    }

    /// Each word a list is ordered by is one its column takes, and each it takes has a place.
    #[test]
    fn the_words_in_order_are_the_ones_their_columns_take() -> Result<(), Box<dyn std::error::Error>>
    {
        for (table, column, words) in WORDS_IN_ORDER {
            let column = find_pg_table(table)
                .and_then(|table| table.find_column(column))
                .ok_or(column)?;
            let mut placed: Vec<&str> = words
                .split(", ")
                .map(|word| word.trim_matches('\''))
                .collect();
            let mut taken = column.values_it_takes().to_vec();
            placed.sort_unstable();
            taken.sort_unstable();
            assert_eq!(placed, taken, "{table}");
        }
        Ok(())
    }

    /// A read's order through a relation reads only the related records its caller reads the column
    /// on; its one-row lookup by id binds nothing for the order it does not run.
    #[test]
    fn the_paged_read_binds_its_order_for_its_caller() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let sort =
            json!({"currentIncidentState": {"order": {"direction": "DESC", "nulls": "LAST"}}});
        let plan = compile_paged_find(
            incident,
            &[branch(json!({}))],
            None,
            sort.as_object(),
            0,
            10,
            &InteractionProps::root(),
            false,
        )?;
        assert!(
            plan.primary_sql.sql.contains(
                "LEFT JOIN \"IncidentState\" srt1 ON srt1.\"_id\" = t0.\"currentIncidentStateId\" AND srt1.\"deletedAt\" IS NULL"
            ),
            "{}",
            plan.primary_sql.sql
        );
        assert!(
            plan.primary_sql
                .sql
                .contains("ORDER BY srt1.\"order\" DESC NULLS LAST, t0.\"_id\" ASC"),
            "{}",
            plan.primary_sql.sql
        );
        assert!(
            !plan.primary_sql.sql.contains("ORDER BY (SELECT"),
            "relation sort must use LEFT JOIN rather than correlated subquery: {}",
            plan.primary_sql.sql
        );
        // Sorting by two columns on the same relation shares a single LEFT JOIN.
        let multi_col_sort = json!({"currentIncidentState": {"order": "DESC", "name": "ASC"}});
        let multi_plan = compile_paged_find(
            incident,
            &[branch(json!({}))],
            None,
            multi_col_sort.as_object(),
            0,
            10,
            &InteractionProps::root(),
            false,
        )?;
        assert_eq!(
            multi_plan
                .primary_sql
                .sql
                .matches("LEFT JOIN \"IncidentState\"")
                .count(),
            1,
            "{}",
            multi_plan.primary_sql.sql
        );
        // Two-hop nested relation sort chains two LEFT JOINs without nested subqueries.
        let timeline = find_pg_table("IncidentStateTimeline").ok_or("timeline")?;
        let nested_sort = json!({"incident": {"currentIncidentState": {"order": "ASC"}}});
        let nested_plan = compile_paged_find(
            timeline,
            &[branch(json!({}))],
            None,
            nested_sort.as_object(),
            0,
            10,
            &InteractionProps::root(),
            false,
        )?;
        assert!(
            nested_plan.primary_sql.sql.contains(
                "LEFT JOIN \"Incident\" srt1 ON srt1.\"_id\" = t0.\"incidentId\" AND srt1.\"deletedAt\" IS NULL LEFT JOIN \"IncidentState\" srt2 ON srt2.\"_id\" = srt1.\"currentIncidentStateId\" AND srt2.\"deletedAt\" IS NULL"
            ),
            "{}",
            nested_plan.primary_sql.sql
        );
        assert!(
            nested_plan
                .primary_sql
                .sql
                .contains("ORDER BY srt2.\"order\" ASC, t0.\"_id\" ASC"),
            "{}",
            nested_plan.primary_sql.sql
        );
        let by_id = compile_paged_find(
            incident,
            &[branch(json!({"_id": U1}))],
            None,
            sort.as_object(),
            0,
            1,
            &InteractionProps::root(),
            false,
        )?;
        assert!(!by_id.primary_sql.sql.contains("ORDER BY"));
        assert_eq!(by_id.sort_items[0].relations, ["currentIncidentState"]);
        Ok(())
    }

    #[test]
    fn compile_update_with_row_sql_overrides_literals_and_skips_virtual_or_blank(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let inv = find_pg_table("InventoryItem").ok_or("InventoryItem")?;
        let props = InteractionProps::root();

        let mut row_sql = BTreeMap::new();
        row_sql.insert(
            "isVisibleOnStatusPage".to_string(),
            "(\"isPrivate\" IS NOT TRUE)".to_string(),
        );
        row_sql.insert("title".to_string(), "   ".to_string());
        row_sql.insert("updatedAt".to_string(), "NOW()".to_string());

        let compiled = compile_update_with_row_sql(
            incident,
            &[branch(json!({"_id": U1}))],
            json!({
                "title": "Still literal",
                "isVisibleOnStatusPage": true,
            })
            .as_object()
            .ok_or("obj")?,
            &row_sql,
            &props,
        )?;
        assert!(
            compiled
                .sql
                .contains("\"isVisibleOnStatusPage\" = ((\"isPrivate\" IS NOT TRUE))"),
            "{}",
            compiled.sql
        );
        // Blank row_write_sql does not shadow the literal title; non-blank overrides the literal.
        assert!(compiled.sql.contains("\"title\" = $1"), "{}", compiled.sql);
        assert!(
            !compiled.sql.contains("\"isVisibleOnStatusPage\" = $"),
            "{}",
            compiled.sql
        );
        assert!(
            compiled.sql.contains(MONOTONIC_UPDATED_AT_SQL),
            "{}",
            compiled.sql
        );

        let mut virtual_sql = BTreeMap::new();
        virtual_sql.insert("inventoryStatus".to_string(), "'live'".to_string());
        let inv_compiled = compile_update_with_row_sql(
            inv,
            &[branch(json!({"_id": U1}))],
            &Map::new(),
            &virtual_sql,
            &props,
        )?;
        assert!(
            !inv_compiled.sql.contains("inventoryStatus"),
            "{}",
            inv_compiled.sql
        );
        Ok(())
    }

    /// `A4-T1-06`: `MultiSearch` resolves `@VirtualColumn` SQL expressions instead of emitting raw
    /// physical column references.
    #[test]
    fn multi_search_resolves_virtual_column_sql_expressions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let inv = find_pg_table("InventoryItem").ok_or("InventoryItem")?;
        let props = InteractionProps::root();
        let mut binder = ParamBinder::new();
        let sql = compile_branches_where(
            inv,
            "t0",
            &[branch(json!({
                "search": {
                    "_type": "MultiSearch",
                    "value": "dc-west",
                    "fields": ["entityType", "placementDatacenter"]
                }
            }))],
            &props,
            false,
            &mut binder,
        )?;
        assert!(
            sql.contains("CAST(t0.\"entityType\" AS TEXT) ILIKE"),
            "{sql}"
        );
        assert!(
            sql.contains("vcenter.datacenter.name"),
            "virtual column SQL expression must be expanded inside MultiSearch: {sql}"
        );
        assert!(
            !sql.contains("t0.\"placementDatacenter\""),
            "raw physical reference to virtual column must never be emitted: {sql}"
        );
        Ok(())
    }

    /// `A4-T1-07`: `parse_timestamp` / timestamp binding accepts `datetime-local`, offset-less ISO,
    /// space-separated timestamps (with and without offset), date-only, and RFC3339, interpreting
    /// offset-less values as UTC while rejecting malformed strings.
    #[test]
    fn timestamp_binding_accepts_datetime_local_offsetless_iso_and_space_formats(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let cases = [
            ("2026-06-15T14:30", "2026-06-15T14:30:00+00:00"),
            ("2026-06-15T14:30:45", "2026-06-15T14:30:45+00:00"),
            ("2026-06-15T14:30:45.123", "2026-06-15T14:30:45.123+00:00"),
            ("2026-06-15 14:30", "2026-06-15T14:30:00+00:00"),
            ("2026-06-15 14:30:45.5", "2026-06-15T14:30:45.500+00:00"),
            ("2026-06-15 16:30:45+02:00", "2026-06-15T14:30:45+00:00"),
            ("2026-06-15 16:30+02:00", "2026-06-15T14:30:00+00:00"),
            ("2026-06-15T14:30:00Z", "2026-06-15T14:30:00+00:00"),
            ("2026-06-15", "2026-06-15T00:00:00+00:00"),
        ];
        for (input, expected_rfc3339) in cases {
            let mut binder = ParamBinder::new();
            let _sql = compile_branches_where(
                incident,
                "t0",
                &[branch(json!({ "createdAt": input }))],
                &props,
                false,
                &mut binder,
            )?;
            let params = binder.into_params();
            let bound = params
                .iter()
                .find_map(|p| match p {
                    SqlParam::Timestamp(dt) => Some(*dt),
                    _ => None,
                })
                .ok_or_else(|| format!("expected Timestamp param for {input}"))?;
            let expected =
                chrono::DateTime::parse_from_rfc3339(expected_rfc3339)?.with_timezone(&chrono::Utc);
            assert_eq!(bound, expected, "input={input}");
        }

        // Malformed timestamp string must still be rejected.
        let mut bad_binder = ParamBinder::new();
        assert!(compile_branches_where(
            incident,
            "t0",
            &[branch(json!({ "createdAt": "not-a-timestamp" }))],
            &props,
            false,
            &mut bad_binder,
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn multi_tenant_relation_sort_evaluates_reach_per_project(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let table = find_pg_table("MonitorStatusTimeline").ok_or("MonitorStatusTimeline")?;
        let p_full = "11111111-1111-4111-8111-111111111111";
        let p_label = "22222222-2222-4222-8222-222222222222";
        let p_sso = "33333333-3333-4333-8333-333333333333";
        let p_none = "44444444-4444-4444-8444-444444444444";
        let label_id = "55555555-5555-4555-8555-555555555555";
        let user_id = "66666666-6666-4666-8666-666666666666";

        let mut props = InteractionProps::for_user(user_id, None::<String>);
        props.is_multi_tenant_request = true;
        props.user_tenant_access_permission.insert(
            p_full.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("ProjectOwner")],
            },
        );
        props.user_tenant_access_permission.insert(
            p_label.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![
                    UserPermission::allow("EditProjectMonitor").with_labels([label_id])
                ],
            },
        );
        props.user_tenant_access_permission.insert(
            p_sso.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: true,
                permissions: vec![UserPermission::allow("ProjectOwner")],
            },
        );
        props.user_tenant_access_permission.insert(
            p_none.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("Viewer")],
            },
        );

        // `incomingEmailCustomLocalPart` is NOT `can_read_on_relation_query` and requires
        // editor-level read permission on `Monitor`.
        let sort = json!({ "monitor": { "incomingEmailCustomLocalPart": "ASC" } })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let mut binder = ParamBinder::new();
        let (_items, sql) = compile_sort_for(table, "t0", Some(&sort), None, &props, &mut binder)?;
        assert!(
            !sql.contains("AND FALSE"),
            "authorized projects must not collapse to FALSE: {sql}"
        );
        assert!(
            sql.contains(" OR "),
            "expected per-project OR branches for full + label-scoped projects: {sql}"
        );
        assert!(
            sql.contains("MonitorLabel"),
            "label-scoped project branch must enforce MonitorLabel reach: {sql}"
        );
        let bound_uuids: Vec<String> = binder
            .into_params()
            .into_iter()
            .filter_map(|p| match p {
                SqlParam::Uuid(u) => Some(u.to_string()),
                _ => None,
            })
            .collect();
        assert!(bound_uuids.contains(&p_full.to_string()), "{bound_uuids:?}");
        assert!(
            bound_uuids.contains(&p_label.to_string()),
            "{bound_uuids:?}"
        );
        assert!(
            !bound_uuids.contains(&p_sso.to_string()),
            "SSO-awaited project must be excluded: {bound_uuids:?}"
        );
        assert!(
            !bound_uuids.contains(&p_none.to_string()),
            "unauthorized project must be excluded: {bound_uuids:?}"
        );

        // When no project authorizes the column, the subquery narrows to FALSE.
        let mut no_access = InteractionProps::for_user(user_id, None::<String>);
        no_access.is_multi_tenant_request = true;
        no_access.user_tenant_access_permission.insert(
            p_none.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("Viewer")],
            },
        );
        let mut no_binder = ParamBinder::new();
        let (_items, no_sql) =
            compile_sort_for(table, "t0", Some(&sort), None, &no_access, &mut no_binder)?;
        assert!(
            no_sql.contains("AND FALSE"),
            "zero-access multi-tenant sort must emit FALSE: {no_sql}"
        );

        // A relation-label column (`name`) readable by every reader of the relation needs no
        // per-project reach clause at all.
        let name_sort = json!({ "monitor": { "name": "ASC" } })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let mut name_binder = ParamBinder::new();
        let (_items, name_sql) = compile_sort_for(
            table,
            "t0",
            Some(&name_sort),
            None,
            &props,
            &mut name_binder,
        )?;
        assert!(
            !name_sql.contains("projectId"),
            "relation-label sort should not add redundant projectId conditions: {name_sql}"
        );

        // R4-DATA-005: deeply nested relation sort (> MAX_SORT_RELATION_DEPTH) and filter
        // (> MAX_FILTER_RELATION_DEPTH) are refused to prevent deep JOIN/EXISTS amplification.
        let deep_sort = json!({
            "monitor": {
                "project": {
                    "createdByUser": {
                        "profilePictureFile": {
                            "name": "ASC"
                        }
                    }
                }
            }
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let mut deep_binder = ParamBinder::new();
        assert!(matches!(
            compile_sort_for(
                table,
                "t0",
                Some(&deep_sort),
                None,
                &props,
                &mut deep_binder
            ),
            Err(DbError::BadData(_))
        ));

        let deep_filter = json!({
            "monitor": {
                "project": {
                    "createdByUser": {
                        "profilePictureFile": {
                            "name": "x"
                        }
                    }
                }
            }
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let mut filter_binder = ParamBinder::new();
        assert!(matches!(
            compile_branches_where(
                table,
                "t0",
                &[ScopedQueryBranch {
                    query: deep_filter,
                    scope_predicates: Vec::new(),
                }],
                &props,
                false,
                &mut filter_binder,
            ),
            Err(DbError::BadData(_))
        ));
        Ok(())
    }

    /// One comparison of a long stored text with a long pattern keeps a core of PostgreSQL busy
    /// for minutes, and no time limit ends it: what one query looks for is counted, however it is
    /// written and however many texts it is spread over.
    #[test]
    fn a_query_looks_for_so_much_text_and_no_more() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let too_much = || {
            bad("A query can look for at most 8192 characters in all, counted for each column it looks in. Search for a shorter text, or for fewer at once.")
        };
        let text = |characters: usize| "a".repeat(characters);

        // Each operator, with what it adds to the text, on a column and on a custom field, which
        // is compared as it is and as a list.
        for (operator, added) in [
            ("Search", 2),
            ("NotContains", 2),
            ("StartsWith", 1),
            ("EndsWith", 1),
            ("Wildcard", 0),
            ("NotWildcard", 0),
        ] {
            let looked_for =
                |characters: usize| typed(operator, json!({ "value": text(characters) }));
            let in_column = |characters| json!({ "title": looked_for(characters) });
            let in_field =
                |characters| json!({ "customFields": { "Team": looked_for(characters) } });
            let through_a_relation =
                |characters| json!({ "currentIncidentState": { "name": looked_for(characters) } });
            where_sql(incident, in_column(8192 - added), &props)?;
            where_sql(incident, in_field(4096 - added), &props)?;
            where_sql(incident, through_a_relation(8192 - added), &props)?;
            for refused in [
                in_column(8193 - added),
                in_field(4097 - added),
                through_a_relation(8193 - added),
            ] {
                assert_eq!(
                    where_sql(incident, refused, &props),
                    too_much(),
                    "{operator}"
                );
            }
        }

        // Once for every column, each of which it is compared with.
        let in_columns = |fields: &[&str], characters: usize| {
            typed(
                "MultiSearch",
                json!({ "fields": fields, "value": text(characters) }),
            )
        };
        let two = ["title", "description"];
        where_sql(incident, json!({ "_s": in_columns(&two, 4094) }), &props)?;
        // A column named again is one, and the white space around a text is none of it.
        let named_again = in_columns(&["title", "title"], 8190);
        where_sql(incident, json!({ "_s": named_again }), &props)?;
        let pasted = typed(
            "Search",
            json!({ "value": format!("{}x{}", " ".repeat(9000), " ".repeat(9000)) }),
        );
        where_sql(incident, json!({ "title": pasted }), &props)?;
        // In characters, not in bytes.
        let in_japanese = typed("Search", json!({ "value": "\u{652f}".repeat(8190) }));
        where_sql(incident, json!({ "title": in_japanese }), &props)?;

        // And those of one query together, whichever way it holds them.
        let half = typed("Search", json!({ "value": text(4094) }));
        let more_than_half = typed("Search", json!({ "value": text(4095) }));
        let both = |one: &Value, other: &Value| {
            [
                json!({ "title": one, "description": other }),
                json!({ "title": one, "currentIncidentState": { "name": other } }),
                json!({ "filterGroups": typed("FilterGroups", json!({ "groups": [{ "title": one }, { "title": other }] })) }),
            ]
        };
        for fits in both(&half, &half) {
            where_sql(incident, fits, &props)?;
        }
        let in_many_keys: Map<String, Value> = (0..600)
            .map(|at| (format!("_search{at}"), in_columns(&["title"], 1)))
            .collect();
        for refused in both(&half, &more_than_half).into_iter().chain([
            json!({ "_s": in_columns(&two, 4095) }),
            json!({ "_a": in_columns(&two, 2047), "_b": in_columns(&two, 2048) }),
            // However short each is.
            Value::Object(in_many_keys),
            json!({ "title": typed("Wildcard", json!({ "value": vec![text(200); 50] })) }),
        ]) {
            let keys: Vec<String> = refused
                .as_object()
                .map(|query| query.keys().cloned().collect())
                .unwrap_or_default();
            assert_eq!(
                where_sql(incident, refused, &props),
                too_much(),
                "{:?}",
                keys.first()
            );
        }

        // A filter that compares whole values looks for no text.
        let whole = text(100_000);
        for compares in [
            json!({ "title": whole }),
            json!({ "title": typed("Includes", json!({ "value": [whole] })) }),
            json!({ "customFields": { "Team": whole } }),
        ] {
            where_sql(incident, compares, &props)?;
        }

        // In a read across projects each project's part looks for the same text in rows of its
        // own.
        let of_project = |project: &str| {
            let looked_for = typed("Search", json!({ "value": text(8190) }));
            branch(json!({ "projectId": project, "title": looked_for }))
        };
        let of_projects = [of_project(U1), of_project(U2), of_project(U3)];
        let mut binder = ParamBinder::new();
        compile_branches_where(incident, "t0", &of_projects, &props, false, &mut binder)?;
        Ok(())
    }

    #[test]
    fn many_names_are_looked_up_in_lists_that_a_query_takes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resource = find_pg_table("CloudResource").ok_or("CloudResource")?;
        let props = InteractionProps::root();
        // Of an Azure subnet, of 200 characters or so, and short ones with more escapes than text.
        let long = |at: usize| format!("*/subscriptions/{}/subnets/snet-{at:03}", "a".repeat(160));
        let short = |at: usize| format!("*{}{at}", "_".repeat(20));
        for (names, of_each) in [
            ((0..200).map(long).collect::<Vec<_>>(), 31),
            ((0..200).map(short).collect(), 50),
        ] {
            let batches = wildcard_batches(names.clone());
            assert_eq!(batches.concat(), names);
            assert_eq!(batches.first().map(Vec::len), Some(of_each));
            for batch in batches {
                // Beside another condition.
                let query = json!({
                    "cloudAccountId": typed("Wildcard", json!({ "value": "1".repeat(100) })),
                    "providerResourceId": typed("Wildcard", json!({ "value": batch })),
                });
                where_sql(resource, query, &props)?;
            }
        }
        assert!(wildcard_batches(Vec::new()).is_empty());
        // One that no query looks for stands alone, and keeps none of the others out.
        let too_long = "a".repeat(9000);
        assert_eq!(
            wildcard_batches(["a".to_string(), too_long.clone(), "b".to_string()]),
            [vec!["a".to_string()], vec![too_long], vec!["b".to_string()]]
        );
        Ok(())
    }

    /// A column holds one value: whether it is each of several is one question with one list, and
    /// not one for each value, which PostgreSQL would plan one by one.
    #[test]
    fn a_value_is_compared_with_a_long_list_in_one_condition(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let many = |value: &dyn Fn(usize) -> Value| -> Value { (1..=1000).map(value).collect() };
        let id = |at: usize| format!("11111111-1111-4111-8111-{at:012}");
        for (column, values) in [
            ("title", many(&|at| json!(format!("Outage {at}")))),
            ("incidentNumber", many(&|at| json!(at))),
            ("incidentSeverityId", many(&|at| json!(id(at)))),
            (
                "declaredAt",
                many(&|at| json!(format!("2026-12-01T10:00:00.{at:04}Z"))),
            ),
            ("isPrivate", many(&|at| json!(at % 2 == 0))),
        ] {
            let mut binder = ParamBinder::new();
            let asked = branch(json!({ column: typed("IncludesAll", json!({ "value": values })) }));
            let sql = compile_branches_where(incident, "t0", &[asked], &props, true, &mut binder)?;
            assert_eq!(binder.into_params().len(), 1, "{column}");
            assert!(sql.len() < 100, "{column}: {sql}");
        }
        // One value is that value, which an index finds.
        let only = json!({ "title": typed("IncludesAll", json!({ "value": ["Outage"] })) });
        let sql = where_sql(incident, only, &props)?;
        assert!(sql.ends_with(r#"t0."title" = $1"#), "{sql}");
        Ok(())
    }

    /// What one filter may ask PostgreSQL to plan has an end, however it is written.
    #[test]
    fn a_query_writes_so_many_conditions_and_no_more() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let fields = |keys: usize, values: usize| {
            let values: Vec<String> = (0..values).map(|at| format!("Value {at}")).collect();
            let keys = (0..keys).map(|at| {
                let any = typed("Includes", json!({ "value": values }));
                (format!("Field {at}"), any)
            });
            json!({ "customFields": Value::Object(keys.collect()) })
        };
        where_sql(incident, fields(10, 200), &props)?;
        where_sql(incident, fields(50, 40), &props)?;
        let too_much = bad("This query has too many conditions. Filter by fewer values at once.");
        assert_eq!(where_sql(incident, fields(50, 200), &props), too_much);
        // Those of every project's part together.
        let of_projects: Vec<ScopedQueryBranch> =
            (1..=8).map(|_| branch(fields(10, 200))).collect();
        let mut binder = ParamBinder::new();
        let compiled =
            compile_branches_where(incident, "t0", &of_projects, &props, false, &mut binder);
        assert_eq!(compiled, too_much);
        // A person in a great many projects asks the same short thing in each.
        let of_projects: Vec<ScopedQueryBranch> = (0..1000)
            .map(|at| {
                branch(json!({
                    "projectId": format!("11111111-1111-4111-8111-{at:012}"),
                    "currentIncidentStateId": typed("Includes", json!({ "value": [U1, U2] })),
                    "title": typed("Search", json!({ "value": "checkout" })),
                }))
            })
            .collect();
        let mut binder = ParamBinder::new();
        compile_branches_where(incident, "t0", &of_projects, &props, false, &mut binder)?;
        Ok(())
    }

    /// PostgreSQL makes a join of a condition on linked records, and what it takes to plan many
    /// of those grows with the square of their number.
    #[test]
    fn a_filter_for_all_of_many_labels_makes_few_joins() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let labels = |count: usize| -> Vec<String> {
            (0..count)
                .map(|at| format!("11111111-1111-4111-8111-{at:012}"))
                .collect()
        };
        for (count, looked_up) in [(8, 0), (9, 1), (64, 56)] {
            let all_of = typed("IncludesAll", json!({ "value": labels(count) }));
            let sql = where_sql(incident, json!({ "labels": all_of }), &props)?;
            assert_eq!(sql.matches("EXISTS (").count(), count);
            assert_eq!(sql.matches(" OR FALSE)").count(), looked_up, "{sql}");
        }
        let groups: Vec<Vec<String>> = labels(20).into_iter().map(|label| vec![label]).collect();
        let of_each = typed("IncludesAnyOfGroups", json!({ "value": groups }));
        let sql = where_sql(incident, json!({ "labels": of_each }), &props)?;
        assert_eq!(sql.matches(" OR FALSE)").count(), 12, "{sql}");

        // The projects of a read across many share them, and each has four of its own.
        let across = |projects: usize, count: usize| {
            let all_of = typed("IncludesAll", json!({ "value": labels(count) }));
            let of_projects = vec![branch(json!({ "labels": all_of })); projects];
            let mut binder = ParamBinder::new();
            compile_branches_where(incident, "t0", &of_projects, &props, false, &mut binder)
        };
        across(2, 32)?;
        across(500, 4)?;
        for (projects, count) in [(1, 65), (2, 33), (500, 5)] {
            assert_eq!(
                across(projects, count),
                bad("Query filters reference too many nested relations.")
            );
        }
        Ok(())
    }
}
