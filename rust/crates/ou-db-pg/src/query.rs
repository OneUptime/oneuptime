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

use crate::labelled_references::LabelJoin;
use crate::metadata::{
    find_column, find_link_table_relation, find_relation, is_count_by_group_column,
    is_retired_column, join_table_columns, list_order_spec, target_table_of, OwnerTableRegistry,
};
use crate::props::{DbError, InteractionProps};
use chrono::{DateTime, Utc};
use ou_schema_ir::{PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor};
use ou_wire::ObjectType;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use uuid::Uuid;

/// Example UUID cited in malformed UUID validation errors.
pub const EXAMPLE_UUID: &str = "550e8400-e29b-41d4-a716-446655440000";
/// Maximum glob patterns permitted in a single `Wildcard`/`NotWildcard` filter.
pub const MAX_WILDCARD_PATTERNS: usize = 50;
/// Maximum keys permitted in a single JSONB (`customFields`) query object.
pub const MAX_JSON_QUERY_KEYS: usize = 50;
/// Maximum values per key in a JSONB `Includes`/`Wildcard` filter.
pub const MAX_JSON_QUERY_VALUES_PER_KEY: usize = 200;
/// Maximum byte length of a JSONB query key.
pub const MAX_JSON_QUERY_KEY_LENGTH: usize = 500;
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
    /// Explicit SQL `NULL`.
    Null,
}

/// Fully compiled PostgreSQL statement with strictly positional `$1..$N` parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledSql {
    /// Parameterized SQL string.
    pub sql: String,
    /// Ordered bound parameter values (`params[i]` binds to `$(i + 1)`).
    pub params: Vec<SqlParam>,
}

/// Sequential `$1..$N` parameter allocator.
#[derive(Debug, Default)]
pub struct ParamBinder {
    params: Vec<SqlParam>,
    alias_counter: usize,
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

    /// Generates a unique table/subquery alias (`r1`, `r2`, ...).
    pub fn next_alias(&mut self, prefix: &str) -> String {
        self.alias_counter += 1;
        format!("{prefix}{}", self.alias_counter)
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

/// Formats a column for a `SELECT` projection list (`({virtual_sql}) AS "col"` or `alias."col"`).
pub fn select_column_sql(table_name: &str, col_name: &str, alias: &str) -> Result<String, DbError> {
    let qcol = quote_ident(col_name)?;
    Ok(match virtual_column_sql(table_name, col_name, alias) {
        Some(expr) => format!("({expr}) AS {qcol}"),
        None => format!("{alias}.{qcol}"),
    })
}

/// Formats a column for `WHERE`, `ORDER BY`, or `GROUP BY` (`({virtual_sql})` or `alias."col"`).
pub fn column_expr_sql(table_name: &str, col_name: &str, alias: &str) -> Result<String, DbError> {
    let qcol = quote_ident(col_name)?;
    Ok(match virtual_column_sql(table_name, col_name, alias) {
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

/// Validates a PostgreSQL UUID string, returning `400 BadData` on syntax error.
pub fn validate_uuid(raw: &str) -> Result<Uuid, DbError> {
    let trimmed = raw.trim();
    Uuid::parse_str(trimmed).map_err(|_| {
        DbError::BadData(format!(
            "Invalid UUID \"{trimmed}\". Expected a UUID such as {EXAMPLE_UUID}."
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
            if val == &Value::Bool(false) || val.is_null() {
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
                return Err(DbError::BadData(format!(
                    "Unknown select column '{key}' on '{}'.",
                    table.table_name
                )));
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
        if v == &Value::Bool(false) || v.is_null() {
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
        return Err(DbError::BadData(format!(
            "Unknown sort column '{}' on '{}'.",
            path(),
            listed.table_name
        )));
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
        let suggested = ["name", "title"]
            .into_iter()
            .find(|candidate| find_column(target, candidate).is_some())
            .unwrap_or("createdAt");
        return Err(DbError::BadData(format!(
            "{} cannot be sorted by \"{}\" with {order}: it is a related record ({}), and a related record sorts the list by one of its own fields. Send {} to sort by its {suggested}, or name another of its fields.",
            listed.plural_name,
            path(),
            target.singular_name,
            sort_example(&path(), suggested)
        )));
    };
    let mut deeper = relations.to_vec();
    deeper.push(field.to_string());
    for (related_field, related_order) in fields {
        push_sort_items(listed, target, &deeper, related_field, related_order, items)?;
    }
    Ok(())
}

/// `{ "a": { "b": { "name": "ASC" } } }` for the path `a.b` and the field `name`.
fn sort_example(path: &str, field: &str) -> String {
    let mut example = format!("{{ \"{field}\": \"ASC\" }}");
    for part in path.rsplit('.') {
        example = format!("{{ \"{part}\": {example} }}");
    }
    example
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
        return column_expr_sql(table.table_name, column, alias);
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
    let value = sort_value_sql(target, &sub, rest, column, props, binder)?;
    let mut conditions = vec![format!(
        "{sub}.\"_id\" = {alias}.{}",
        quote_ident(join_column)?
    )];
    if find_column(target, "deletedAt").is_some() {
        conditions.push(format!("{sub}.\"deletedAt\" IS NULL"));
    }
    let mut held = crate::record_privacy::relation_conditions(table, first, props, true);
    if rest.is_empty() {
        let mut read = Map::new();
        read.insert(column.to_string(), Value::Bool(true));
        held.extend(crate::related_columns::filter_conditions(
            target, &read, props, None,
        ));
    }
    for condition in &held {
        conditions.push(condition.compile(&sub, binder)?);
    }
    Ok(format!(
        "(SELECT {value} FROM {} {sub} WHERE {})",
        quote_table_ident(target.table_name)?,
        conditions.join(" AND ")
    ))
}

/// Validates and compiles `ORDER BY` clauses:
/// - Applies default sort (`@ListOrderColumn` / `NUMBERED_LIST_TABLES` or `createdAt DESC`)
/// - Always appends `"_id" ASC` deterministic tiebreaker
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
    let empty = Map::new();
    let cleaned = sanitize_retired_sort(table, raw_sort.unwrap_or(&empty));

    let mut items = Vec::new();
    if cleaned.is_empty() {
        if let Some(spec) = list_order_spec(table.table_name) {
            // A movable list in its order: every one holds its order column.
            items.extend(find_column(table, spec.column).map(|_| SortItem {
                relations: Vec::new(),
                column: spec.column.to_string(),
                direction: if spec.descending {
                    SortDirection::Desc
                } else {
                    SortDirection::Asc
                },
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
            push_sort_items(table, table, &[], col_name, dir_val, &mut items)?;
        }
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

    let mut parts = Vec::with_capacity(items.len());
    for item in &items {
        let expr = sort_value_sql(table, alias, &item.relations, &item.column, props, binder)?;
        let nulls = item.nulls.map_or("", SortNulls::as_sql);
        parts.push(format!("{expr} {}{nulls}", item.direction.as_sql()));
    }
    Ok((items, parts.join(", ")))
}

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
        let qcol = quote_ident(col.name)?;
        parts.push(format!(
            "CAST({alias}.{qcol} AS TEXT) ILIKE {p} ESCAPE '\\'"
        ));
    }
    Ok(format!("({})", parts.join(" OR ")))
}

/// The table a relation points at. The schema gives every relation's target a table; a
/// relation whose target is not one is refused rather than followed.
fn relation_target(rel: &PgRelationDescriptor) -> Result<&'static PgTableDescriptor, DbError> {
    target_table_of(rel).ok_or_else(|| {
        DbError::BadData(format!(
            "Unknown target table '{}' for relation '{}'.",
            rel.target_table, rel.property_name
        ))
    })
}

/// The column of a many-to-one relation holding the related row's id (the schema gives every
/// one a join column).
fn m2o_join_column(rel: &PgRelationDescriptor) -> Result<&'static str, DbError> {
    rel.join_column.ok_or_else(|| {
        DbError::BadData(format!(
            "Many-to-One relation '{}' has no join column.",
            rel.property_name
        ))
    })
}

/// The join table of a many-to-many relation (the schema gives every one a join table).
fn m2m_join_table(rel: &PgRelationDescriptor) -> Result<&'static str, DbError> {
    rel.join_table.ok_or_else(|| {
        DbError::BadData(format!(
            "Many-to-Many relation '{}' has no join table.",
            rel.property_name
        ))
    })
}

/// A filter of the request's own through the relation `rel` (`compile_held_relation_filter`).
#[cfg(test)]
fn compile_relation_filter(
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
    ScopedQueryBranch {
        query: filter.clone(),
        scope_predicates,
    }
}

fn compile_owned_by(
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

        let frag = compile_jsonb_key_predicate(
            &col_ref,
            &key_cast,
            &as_text,
            &as_json,
            &missing_or_null,
            val,
            binder,
        )?;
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

fn compile_jsonb_ordering(
    as_text: &str,
    sql_op: &str,
    val: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let unwrapped = unwrap_typed_wire_scalar(val)?;
    if let Some(num) = unwrapped.as_f64() {
        let p_regex = binder.push(SqlParam::Text(NUMERIC_TEXT_SQL_REGEX.to_string()));
        let p_num = binder.push(SqlParam::F64(num));
        return Ok(format!(
            "({as_text} ~ {p_regex} AND CAST({as_text} AS NUMERIC) {sql_op} {p_num})"
        ));
    }
    let s = value_to_plain_string(&unwrapped)?;
    let p = binder.push(SqlParam::Text(s));
    Ok(format!("({as_text} {sql_op} {p})"))
}

fn compile_jsonb_key_predicate(
    col_ref: &str,
    key_cast: &str,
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
                        return Ok(format!(
                            "({col_ref} IS NULL OR NOT ({col_ref} ? {key_cast}) OR NOT {eq})"
                        ));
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
                            return Ok(match op {
                                ObjectType::Includes => "FALSE".to_string(),
                                _ => "TRUE".to_string(),
                            });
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
                        let raw_id = map.get("value").and_then(Value::as_str).ok_or_else(|| {
                            DbError::BadData(format!("{tag} requires a watchlist UUID string."))
                        })?;
                        let wl_id = validate_uuid(raw_id)?;
                        let sub = binder.next_alias("wl");
                        let p = binder.push(SqlParam::Uuid(wl_id));
                        let exists = format!(
                            "EXISTS (SELECT 1 FROM \"SecurityWatchlistItem\" {sub} WHERE {sub}.\"securityWatchlistId\" = {p} AND {sub}.\"deletedAt\" IS NULL AND LOWER(CAST({col_ref} AS TEXT)) = LOWER({sub}.\"value\"))"
                        );
                        return if op == ObjectType::NotOnWatchlist {
                            Ok(format!("({col_ref} IS NULL OR NOT {exists})"))
                        } else {
                            Ok(exists)
                        };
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

fn parse_uuid_list(items: &[Value]) -> Result<Vec<Uuid>, DbError> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(extract_uuid(item)?);
    }
    Ok(out)
}

/// Unwraps typed scalar OneUptime wire envelopes (`ObjectID`, `Name`, `Email`, `DateTime`, `Port`, etc.).
pub fn unwrap_typed_wire_scalar(val: &Value) -> Result<Value, DbError> {
    let Some(map) = val.as_object() else {
        return Ok(val.clone());
    };
    let Some(tag) = map.get("_type").and_then(Value::as_str) else {
        return Ok(val.clone());
    };
    match ObjectType::parse(tag) {
        Some(
            ObjectType::ObjectID
            | ObjectType::Decimal
            | ObjectType::Name
            | ObjectType::Email
            | ObjectType::Phone
            | ObjectType::Color
            | ObjectType::Domain
            | ObjectType::Version
            | ObjectType::IP
            | ObjectType::Route
            | ObjectType::URL
            | ObjectType::Permission
            | ObjectType::Port
            | ObjectType::Hostname
            | ObjectType::HashedString
            | ObjectType::DateTime
            | ObjectType::PositiveNumber,
        ) => Ok(map.get("value").cloned().unwrap_or(Value::Null)),
        Some(
            ObjectType::Recurring
            | ObjectType::RestrictionTimes
            | ObjectType::MonitorSteps
            | ObjectType::MonitorStep
            | ObjectType::MonitorCriteria
            | ObjectType::MonitorCriteriaInstance
            | ObjectType::DashboardComponent
            | ObjectType::DashboardViewConfig
            | ObjectType::Buffer,
        ) => Ok(val.clone()),
        _ => Ok(val.clone()),
    }
}

fn value_to_plain_string(val: &Value) -> Result<String, DbError> {
    match val {
        Value::String(s) => Ok(s.clone()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        _ => Err(DbError::BadData(
            "Expected a scalar text, number, or boolean value.".to_string(),
        )),
    }
}

/// Decodes Node's `JSONFunctions` `Buffer` envelope:
/// `{"_type": "Buffer", "value": {"type": "Buffer", "data": [<0..=255>, ...]}}`.
/// Matches `ou_domain_core::file_uploads` (`buffer_bytes`) so what is scanned is what is stored.
pub fn decode_buffer_object(val: &Value) -> Option<Vec<u8>> {
    let map = val.as_object()?;
    if map.get("_type")?.as_str()? != "Buffer" {
        return None;
    }
    let inner = map.get("value")?.as_object()?;
    if inner.get("type")?.as_str()? != "Buffer" {
        return None;
    }
    inner
        .get("data")?
        .as_array()?
        .iter()
        .map(|item| u8::try_from(item.as_u64()?).ok())
        .collect()
}

/// Decodes a standard or URL-safe RFC 4648 base64 string (ignoring ASCII whitespace, supporting
/// optional `=` padding) into raw bytes.
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut vals: Vec<u8> = Vec::with_capacity(input.len());
    let mut padding_seen = false;
    let mut pad_count = 0usize;
    for byte in input.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            padding_seen = true;
            pad_count += 1;
            if pad_count > 2 {
                return None;
            }
            continue;
        }
        if padding_seen {
            return None;
        }
        let v = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    if vals.len() % 4 == 1 {
        return None;
    }
    if pad_count > 0 && !(vals.len() + pad_count).is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    let (chunks, rem) = vals.as_chunks::<4>();
    for chunk in chunks {
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        out.push((chunk[1] << 4) | (chunk[2] >> 2));
        out.push((chunk[2] << 6) | chunk[3]);
    }
    match rem.len() {
        0 => {}
        2 => {
            out.push((rem[0] << 2) | (rem[1] >> 4));
        }
        3 => {
            out.push((rem[0] << 2) | (rem[1] >> 4));
            out.push((rem[1] << 4) | (rem[2] >> 2));
        }
        _ => return None,
    }
    Some(out)
}

/// Decodes a `bytea` column value from either Node's `JSONFunctions` `Buffer` wire envelope or a
/// base64 string (matching `JSONFunctions.deserializeValue` and
/// `DatabaseService.sanitizeCreateOrUpdate`, #14303).
pub fn decode_bytea_value(col_name: &str, val: &Value) -> Result<Vec<u8>, DbError> {
    if let Some(bytes) = decode_buffer_object(val) {
        return Ok(bytes);
    }
    if let Some(encoded) = val.as_str() {
        return decode_base64(encoded).ok_or_else(|| {
            DbError::BadData(format!(
                "Invalid base64 binary value for column '{col_name}'."
            ))
        });
    }
    Err(DbError::BadData(format!(
        "Invalid binary value for column '{col_name}'. Expected a Buffer object or base64 string."
    )))
}

/// Encodes raw `bytea` bytes as Node's `JSONFunctions` `Buffer` wire object:
/// `{"_type": "Buffer", "value": {"type": "Buffer", "data": [<byte>, ...]}}`.
pub fn encode_bytea_wire(bytes: &[u8]) -> Value {
    let data: Vec<Value> = bytes.iter().map(|&b| Value::from(b)).collect();
    json!({
        "_type": "Buffer",
        "value": {
            "type": "Buffer",
            "data": data,
        }
    })
}

/// Decodes PostgreSQL `row_to_json` hex-encoded `bytea` output (`"\\x..."`) into raw bytes.
pub fn decode_pg_bytea_hex(raw: &str) -> Option<Vec<u8>> {
    let hex_part = raw.strip_prefix("\\x")?;
    hex::decode(hex_part).ok()
}

/// What a write of `raw` to a boolean column stores, as [`bind_column_value`] binds it: `None`
/// for null, and for a value the write refuses. A hook that weighs a flag a write sets reads it
/// here, so a `"false"` or a `0` is weighed as the `false` it is written as.
pub fn written_boolean(raw: &Value) -> Option<bool> {
    boolean_of(&unwrap_typed_wire_scalar(raw).ok()?)
}

/// A boolean column's value: `true` and `false`, and the words and digits forms send for them.
fn boolean_of(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        Value::Number(n) if n.as_i64() == Some(1) => Some(true),
        Value::Number(n) if n.as_i64() == Some(0) => Some(false),
        _ => None,
    }
}

/// Binds a value according to `col.sql_type` into `ParamBinder`.
pub fn bind_column_value(
    col: &PgColumnDescriptor,
    raw: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let val = unwrap_typed_wire_scalar(raw)?;
    if val.is_null() {
        return Ok(binder.push(SqlParam::Null));
    }
    match col.sql_type {
        "uuid" => {
            let uuid = extract_uuid(&val)?;
            Ok(binder.push(SqlParam::Uuid(uuid)))
        }
        "boolean" => {
            let b = boolean_of(&val).ok_or_else(|| match &val {
                Value::String(s) => DbError::BadData(format!(
                    "Invalid boolean value \"{s}\" for column '{}'.",
                    col.name
                )),
                _ => DbError::BadData(format!("Invalid boolean value for column '{}'.", col.name)),
            })?;
            Ok(binder.push(SqlParam::Bool(b)))
        }
        "integer" | "int4" | "smallint" | "bigint" => {
            let n = match &val {
                Value::Number(num) => num.as_i64(),
                Value::String(s) => s.trim().parse::<i64>().ok(),
                _ => None,
            }
            .ok_or_else(|| {
                DbError::BadData(format!("Invalid integer value for column '{}'.", col.name))
            })?;
            Ok(binder.push(SqlParam::I64(n)))
        }
        "decimal" | "numeric" => {
            let n = match &val {
                Value::Number(num) => num.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            }
            .filter(|f| f.is_finite())
            .ok_or_else(|| {
                DbError::BadData(format!("Invalid numeric value for column '{}'.", col.name))
            })?;
            // Bind as text cast to `numeric` rather than `float8`, so Postgres preserves all
            // significant digits of IEEE-754 f64 (matching Node's `pg` driver) instead of
            // rounding to 15 digits during `float8 -> numeric` conversion.
            Ok(format!(
                "{}::numeric",
                binder.push(SqlParam::Text(n.to_string()))
            ))
        }
        "timestamptz" => {
            let s = val.as_str().ok_or_else(|| {
                DbError::BadData(format!(
                    "Invalid timestamp value for column '{}'.",
                    col.name
                ))
            })?;
            let ts = parse_timestamp(s).ok_or_else(|| {
                DbError::BadData(format!(
                    "Invalid ISO-8601 timestamp \"{s}\" for column '{}'.",
                    col.name
                ))
            })?;
            Ok(binder.push(SqlParam::Timestamp(ts)))
        }
        "jsonb" => Ok(binder.push(SqlParam::Json(val))),
        "bytea" => {
            let bytes = decode_bytea_value(col.name, &val)?;
            Ok(binder.push(SqlParam::Bytes(bytes)))
        }
        _ => {
            let s = value_to_plain_string(&val)?;
            Ok(binder.push(SqlParam::Text(s)))
        }
    }
}

fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return date
            .and_hms_opt(0, 0, 0)
            .map(|naive| DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
    }
    None
}

/// Binds a list a column is compared with, as a list of the column's own type: PostgreSQL has
/// no `integer = text`. Each value is read as `bind_column_value` reads one.
fn bind_column_array(
    col: &PgColumnDescriptor,
    items: &[Value],
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if col.sql_type == "uuid" {
        let uuids = parse_uuid_list(items)?;
        let p = binder.push(SqlParam::UuidArray(uuids));
        return Ok(format!("{p}::uuid[]"));
    }
    let mut texts = Vec::with_capacity(items.len());
    for item in items {
        let mut value = ParamBinder::new();
        bind_column_value(col, item, &mut value)?;
        texts.push(match value.into_params().pop() {
            Some(SqlParam::Text(text)) => text,
            Some(SqlParam::I64(number)) => number.to_string(),
            Some(SqlParam::Bool(flag)) => flag.to_string(),
            Some(SqlParam::Timestamp(at)) => at.to_rfc3339(),
            _ => {
                return Err(DbError::BadData(
                    "Expected a scalar text, number, or boolean value.".to_string(),
                ))
            }
        });
    }
    let p = binder.push(SqlParam::TextArray(texts));
    let as_the_columns = match col.sql_type {
        "integer" | "int4" | "smallint" | "bigint" => "::bigint[]",
        "decimal" | "numeric" => "::numeric[]",
        "boolean" => "::boolean[]",
        "timestamptz" => "::timestamptz[]",
        _ => "",
    };
    Ok(format!("{p}::text[]{as_the_columns}"))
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

/// Compiles a complete `PagedFind` query plan.
#[allow(clippy::too_many_arguments)]
pub fn compile_paged_find(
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
    let (sort_items, order_by_sql) = if strategy == FindStrategy::SinglePrimaryKeyLookup {
        compile_sort_with_order(table, "t0", raw_sort, sort_keys)?
    } else {
        compile_sort_for(table, "t0", raw_sort, sort_keys, props, &mut binder)?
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

    // Never empty: the sort always ends on `_id`.
    let order_clause = format!(" ORDER BY {order_by_sql}");

    let sql = if strategy == FindStrategy::SinglePrimaryKeyLookup {
        format!(
            "SELECT {} FROM {q_table} t0 WHERE {where_sql} LIMIT 1",
            select_exprs.join(", ")
        )
    } else {
        format!(
            "SELECT {} FROM {q_table} t0 WHERE {where_sql}{order_clause} LIMIT {p_limit} OFFSET {p_offset}",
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

/// Validates and compiles a `POST /<path>/count-by-group` SQL query
/// (`1..=3` groupable columns, `LIMIT 1001` to detect `hasMore`).
pub fn compile_count_by_group(
    table: &PgTableDescriptor,
    branches: &[ScopedQueryBranch],
    group_by: &[String],
    props: &InteractionProps,
    include_deleted: bool,
) -> Result<CompiledSql, DbError> {
    if group_by.is_empty() || group_by.len() > COUNT_BY_GROUP_MAX_COLUMNS {
        return Err(DbError::BadData(format!(
            "A grouped count names from 1 to {COUNT_BY_GROUP_MAX_COLUMNS} columns in groupBy."
        )));
    }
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

/// Compiles a parameterized `INSERT INTO "Table" (...) VALUES ($1, ...) RETURNING "_id"`.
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

    let sql = format!(
        "INSERT INTO {q_table} ({}) VALUES ({}) RETURNING \"_id\"",
        cols.join(", "),
        placeholders.join(", ")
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
pub fn compile_delete(
    table: &PgTableDescriptor,
    branches: &[ScopedQueryBranch],
    hard_delete: bool,
    props: &InteractionProps,
) -> Result<CompiledSql, DbError> {
    let q_table = quote_table_ident(table.table_name)?;
    let mut binder = ParamBinder::new();
    let where_sql = compile_branches_where(table, "t0", branches, props, hard_delete, &mut binder)?;
    let sql = format!("DELETE FROM {q_table} t0 WHERE {where_sql}");
    Ok(CompiledSql {
        sql,
        params: binder.into_params(),
    })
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
    use ou_schema_ir::find_pg_table;
    use serde_json::json;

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
        // IncludesAll, OnWatchlist, NotOnWatchlist
        let q2 = json!({
            "incidentNumber": {"_type": "GreaterThan", "value": 5},
            "version": {"_type": "LessThan", "value": 9},
            "title": {"_type": "NotWildcard", "value": "tmp-*"},
            "slug": {"_type": "IncludesAll", "value": ["a"]},
            "description": {"_type": "OnWatchlist", "value": U1},
            "remediationNotes": {"_type": "NotOnWatchlist", "value": U2},
            "_search": {"_type": "MultiSearch", "value": "outage", "fields": ["title", "description"]}
        });
        let mut b2 = ParamBinder::new();
        let sql2 = compile_branches_where(incident, "t0", &[branch(q2)], &props, true, &mut b2)?;
        assert!(sql2.contains("SecurityWatchlistItem"));
        assert!(
            sql2.contains(".\"securityWatchlistId\" ="),
            "expected securityWatchlistId column in SQL: {sql2}"
        );
        assert!(
            !sql2.contains(".\"watchlistId\""),
            "must not reference nonexistent watchlistId column in SQL: {sql2}"
        );
        assert!(sql2.contains("NOT ILIKE"));
        assert!(sql2.contains("CAST(t0.\"title\" AS TEXT) ILIKE"));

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
        for mode in ["AnyOf", "NoneOf", "AnyOwner", "NoOwner"] {
            let mut bo = ParamBinder::new();
            let osql = compile_branches_where(
                incident,
                "t0",
                &[branch(json!({
                    "owners": {"_type": "OwnedBy", "match": mode, "me": true, "myTeams": true, "userIds": [], "teamIds": []}
                }))],
                &props,
                false,
                &mut bo,
            )?;
            assert!(osql.contains("IncidentOwnerUser"));
            assert!(osql.contains("IncidentOwnerTeam"));
        }

        // 3. LinkedTo on Team.members (link table) & Incident.labels (M2M) & Incident.project (M2O)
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
                "linkedTo": {"_type": "LinkedTo", "match": "NoneOf", "relations": {"labels": [U1], "project": [U2]}}
            }))],
            &props,
            false,
            &mut bl2,
        )?;
        assert!(lsql2.contains("NOT ("));
        assert!(lsql2.contains("IncidentLabel"));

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

        // Sort: default createdAt DESC + _id ASC; descending @ListOrderColumn -> priority DESC + _id ASC
        let (_, inc_sort) = compile_sort(incident, "t0", None)?;
        assert_eq!(inc_sort, "t0.\"createdAt\" DESC, t0.\"_id\" ASC");
        let (_, rule_sort) = compile_sort(site_rule, "t0", None)?;
        assert_eq!(rule_sort, "t0.\"priority\" DESC, t0.\"_id\" ASC");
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
        let del_hard = compile_delete(incident, &[branch(json!({"_id": U1}))], true, &props)?;
        assert!(del_hard.sql.starts_with("DELETE FROM \"Incident\""));
        assert!(!del_hard.sql.contains("\"deletedAt\" IS NULL"));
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
        assert_eq!(
            compile_branches_where(
                incident,
                "t0",
                &[branch(
                    json!({"owners": {"_type": "OwnedBy", "match": "AnyOf"}})
                )],
                &props,
                true,
                &mut bo
            )?,
            "FALSE"
        );
        assert_eq!(
            compile_branches_where(
                incident,
                "t0",
                &[branch(
                    json!({"owners": {"_type": "OwnedBy", "match": "NoneOf"}})
                )],
                &props,
                true,
                &mut bo
            )?,
            "TRUE"
        );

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
        assert_eq!(
            compile_branches_where(
                incident,
                "t0",
                &[branch(
                    json!({"linkedTo": {"_type": "LinkedTo", "match": "NoneOf", "relations": {"labels": []}}})
                )],
                &props,
                true,
                &mut bl,
            )?,
            "TRUE"
        );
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
        assert!(fg_none.starts_with("NOT "));
        assert_eq!(
            compile_branches_where(
                incident,
                "t0",
                &[branch(
                    json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": []}})
                )],
                &props,
                true,
                &mut bfg,
            )?,
            "FALSE"
        );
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
            "TRUE"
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
            json!({"isVisibleOnStatusPage": [1]}),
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
        assert_eq!(value_to_plain_string(&json!(true))?, "true");
        assert_eq!(value_to_plain_string(&json!(42))?, "42");
        assert!(value_to_plain_string(&json!([1])).is_err());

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
            bad("Incidents cannot be sorted by \"project\" with 1: it is a related record (Project), and a related record sorts the list by one of its own fields. Send { \"project\": { \"name\": \"ASC\" } } to sort by its name, or name another of its fields.")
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
            let refused = format!("Unknown query column '{key}' on 'Incident'.");
            assert_eq!(where_sql(incident, plain, &props), bad(&refused));
        }

        // Each refuses what is not its shape.
        assert_eq!(
            where_sql(incident, linked_to(json!({"match": "AnyOf"})), &props),
            bad("LinkedTo requires a 'relations' object.")
        );
        assert_eq!(
            where_sql(
                incident,
                linked_to(json!({"relations": {"monitors": U1}})),
                &props
            ),
            bad("LinkedTo.relations.monitors must be an array of UUIDs.")
        );
        assert_eq!(
            where_sql(incident, groups(json!({"match": "AnyOf"})), &props),
            bad("FilterGroups requires a 'groups' array.")
        );
        assert_eq!(
            where_sql(incident, groups(json!({"groups": [5]})), &props),
            bad("Each group in FilterGroups must be an object.")
        );
        let search = json!({"s": {"_type": "MultiSearch", "value": "x"}});
        assert_eq!(
            where_sql(incident, search, &props),
            bad("MultiSearch requires a 'fields' array.")
        );

        // No groups: none of nothing holds for every row.
        let none_of = groups(json!({"match": "NoneOf", "groups": []}));
        assert_eq!(
            where_sql(incident, none_of, &props)?,
            "t0.\"deletedAt\" IS NULL AND TRUE"
        );
        // Linked to no ids: any of nothing holds for no row.
        let no_ids = linked_to(json!({"relations": {"monitors": []}}));
        assert_eq!(
            where_sql(incident, no_ids, &props)?,
            "t0.\"deletedAt\" IS NULL AND FALSE"
        );
        // A many-to-one relation is linked through its column.
        let project = linked_to(json!({"relations": {"project": [U2]}}));
        assert!(where_sql(incident, project, &props)?.contains("t0.\"projectId\" = ANY($"));

        // Me and my teams, named twice or without a user, are each asked for once.
        let mut b = ParamBinder::new();
        let twice = json!({"me": true, "userIds": [U1], "myTeams": true, "teamIds": [U3]});
        let twice = twice.as_object().ok_or("owners")?;
        let compiled = compile_owned_by(incident, "t0", twice, &props, &mut b);
        assert!(compiled.is_ok(), "{compiled:?}");
        let params = b.into_params();
        assert_eq!(params[0], SqlParam::UuidArray(vec![validate_uuid(U1)?]));
        assert_eq!(params[1], SqlParam::UuidArray(vec![validate_uuid(U3)?]));
        let me = owned_by(json!({"me": true}));
        let anonymous = InteractionProps::root();
        assert_eq!(
            where_sql(incident, me, &anonymous)?,
            "t0.\"deletedAt\" IS NULL AND FALSE"
        );
        Ok(())
    }

    #[test]
    fn jsonb_and_scalar_operators_refuse_what_is_not_their_shape(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let props = InteractionProps::root();
        let json_key = |op: Value| json!({"customFields": {"tier": op}});

        // A json column: an operator on the whole column, and a value that is not an object.
        let is_null = json!({"customFields": {"_type": "IsNull"}});
        assert_eq!(
            where_sql(incident, is_null, &props)?,
            "t0.\"deletedAt\" IS NULL AND t0.\"customFields\" IS NULL"
        );
        let mut b = ParamBinder::new();
        let whole = json!({"customFields": "gold"});
        let sql = compile_branches_where(incident, "t0", &[branch(whole)], &props, false, &mut b)?;
        assert_eq!(sql, "t0.\"deletedAt\" IS NULL AND t0.\"customFields\" = $1");
        assert_eq!(b.into_params(), vec![SqlParam::Json(json!("gold"))]);

        // A json key.
        let start_only = json!({"_type": "InBetween", "startValue": 1});
        assert_eq!(
            where_sql(incident, json_key(start_only), &props),
            bad("InBetween requires endValue.")
        );
        let end_only = json!({"_type": "InBetween", "endValue": 1});
        assert_eq!(
            where_sql(incident, json_key(end_only), &props),
            bad("InBetween requires startValue.")
        );
        let odd_end = json!({"_type": "InBetween", "startValue": 1, "endValue": [2]});
        let scalar_only = "Expected a scalar text, number, or boolean value.";
        assert_eq!(
            where_sql(incident, json_key(odd_end), &props),
            bad(scalar_only)
        );
        let includes = json!({"_type": "Includes", "value": "gold"});
        assert_eq!(
            where_sql(incident, json_key(includes), &props),
            bad("Includes operator requires an array.")
        );
        // An operator a json key has no meaning for, an unknown one, and an object.
        for op in [
            json!({"_type": "OnWatchlist", "value": U1}),
            json!({"_type": "NoSuchOperator"}),
            json!({"plain": "object"}),
        ] {
            assert_eq!(where_sql(incident, json_key(op), &props), bad(scalar_only));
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
                "OnWatchlist requires a watchlist UUID string.",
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
            assert_eq!(where_sql(incident, column(op), &props), bad(scalar_only));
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
                SqlParam::Null,
                SqlParam::Null,
                SqlParam::Text("99.93055555555556".to_string()),
            ]
        );
        let mut b = ParamBinder::new();
        let refused = |name: &str, kind: &str| {
            bad::<String>(&format!("Invalid {kind} value for column '{name}'."))
        };
        assert_eq!(
            bind_column_value(integer, &json!(true), &mut b),
            refused(integer.name, "integer")
        );
        assert_eq!(
            bind_column_value(decimal, &json!(true), &mut b),
            refused(decimal.name, "numeric")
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
            "(EXISTS (SELECT 1 FROM \"MonitorOwnerUser\" io1 WHERE io1.\"monitorId\" = t0.\"monitorId\" AND io1.\"deletedAt\" IS NULL AND io1.\"userId\" = $1 AND io1.\"projectId\" = $3) OR EXISTS (SELECT 1 FROM \"MonitorOwnerTeam\" io2 WHERE io2.\"monitorId\" = t0.\"monitorId\" AND io2.\"deletedAt\" IS NULL AND io2.\"teamId\" = ANY($2::uuid[]) AND io2.\"projectId\" = $4))"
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
            "(EXISTS (SELECT 1 FROM \"MonitorOwnerTeam\" io1 WHERE io1.\"monitorId\" = t0.\"monitorId\" AND io1.\"deletedAt\" IS NULL AND io1.\"teamId\" = ANY($1::uuid[])))"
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
            "(EXISTS (SELECT 1 FROM \"MonitorOwnerUser\" io1 WHERE io1.\"monitorId\" = t0.\"monitorId\" AND io1.\"deletedAt\" IS NULL AND io1.\"userId\" = $1))"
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
        let buffer_wire = encode_bytea_wire(&png_bytes);
        assert_eq!(
            buffer_wire,
            json!({
                "_type": "Buffer",
                "value": { "type": "Buffer", "data": [137, 80, 78, 71, 13, 10, 26, 10] }
            })
        );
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
        assert_eq!(
            bind_column_value(file_col, &encode_bytea_wire(&[]), &mut b)?,
            "$5"
        );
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
        assert!(!ins.sql.contains("inventoryStatus"));
        assert!(!ins.sql.contains("placementCluster"));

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
        assert_eq!(
            refusal(json!({"currentIncidentState": {"nope": "ASC"}})),
            "Unknown sort column 'currentIncidentState.nope' on 'Incident'."
        );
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
                "ORDER BY (SELECT srt1.\"order\" FROM \"IncidentState\" srt1 WHERE srt1.\"_id\" = t0.\"currentIncidentStateId\" AND srt1.\"deletedAt\" IS NULL) DESC NULLS LAST, t0.\"_id\" ASC"
            ),
            "{}",
            plan.primary_sql.sql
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
}
