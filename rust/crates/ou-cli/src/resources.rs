//! Dynamic resource catalog derived directly from `ou-schema-ir`, plus field flag
//! parsing, select-field generation, person email resolution, and delete choices
//! matching `packages/CLI` (`#13728`).

use crate::client::ApiClient;
use crate::error::CliError;
use ou_schema_ir::{ChColumnDescriptor, ChTableDescriptor, PgColumnDescriptor, PgTableDescriptor};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Whether a CLI resource backs a PostgreSQL model or ClickHouse analytics model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceModelType {
    /// PostgreSQL `DatabaseModels` resource.
    Database,
    /// ClickHouse `AnalyticsModels` resource.
    Analytics,
}

/// Action subcommands supported on a resource (e.g. `incident acknowledge`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionSpecKind {
    /// Incident (`INC-N`), supports acknowledge/resolve/add-note (public + internal).
    Incident,
    /// Alert (`ALT-N`), supports acknowledge/resolve/add-note (internal only).
    Alert,
    /// Incident episode (`IE-N`), supports acknowledge/resolve/add-note (public + internal).
    IncidentEpisode,
    /// Alert episode (`AE-N`), supports acknowledge/resolve/add-note (internal only).
    AlertEpisode,
    /// Scheduled maintenance (`SM-N`), supports start/end/add-note (public + internal).
    ScheduledMaintenance,
}

impl ActionSpecKind {
    /// Returns the list of action subcommand names for this resource.
    pub fn action_names(self) -> &'static [&'static str] {
        match self {
            Self::Incident | Self::Alert | Self::IncidentEpisode | Self::AlertEpisode => {
                &["acknowledge", "resolve", "add-note"]
            }
            Self::ScheduledMaintenance => &["start", "end", "add-note"],
        }
    }

    /// Friendly ID prefix (`INC-`, `ALT-`, `IE-`, `AE-`, `SM-`).
    pub fn friendly_prefix(self) -> &'static str {
        match self {
            Self::Incident => "INC",
            Self::Alert => "ALT",
            Self::IncidentEpisode => "IE",
            Self::AlertEpisode => "AE",
            Self::ScheduledMaintenance => "SM",
        }
    }

    /// Whether `add-note --public` is supported on this resource.
    pub fn supports_public_note(self) -> bool {
        matches!(
            self,
            Self::Incident | Self::IncidentEpisode | Self::ScheduledMaintenance
        )
    }

    /// API paths for state table, timeline table, internal note table, and optional public note table.
    pub fn related_api_paths(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static str,
        Option<&'static str>,
    ) {
        match self {
            Self::Incident => (
                "/incident-state",
                "/incident-state-timeline",
                "/incident-internal-note",
                Some("/incident-public-note"),
            ),
            Self::Alert => (
                "/alert-state",
                "/alert-state-timeline",
                "/alert-internal-note",
                None,
            ),
            Self::IncidentEpisode => (
                "/incident-state",
                "/incident-episode-state-timeline",
                "/incident-episode-internal-note",
                Some("/incident-episode-public-note"),
            ),
            Self::AlertEpisode => (
                "/alert-state",
                "/alert-episode-state-timeline",
                "/alert-episode-internal-note",
                None,
            ),
            Self::ScheduledMaintenance => (
                "/scheduled-maintenance-state",
                "/scheduled-maintenance-state-timeline",
                "/scheduled-maintenance-internal-note",
                Some("/scheduled-maintenance-public-note"),
            ),
        }
    }

    /// Foreign key field name pointing back to the parent record on timeline/note tables.
    pub fn parent_id_field(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
            Self::IncidentEpisode => "incidentEpisodeId",
            Self::AlertEpisode => "alertEpisodeId",
            Self::ScheduledMaintenance => "scheduledMaintenanceId",
        }
    }

    /// State foreign key field name on the parent record and state-timeline table.
    pub fn state_id_field(self) -> (&'static str, &'static str) {
        match self {
            Self::Incident => ("currentIncidentStateId", "incidentStateId"),
            Self::Alert => ("currentAlertStateId", "alertStateId"),
            Self::IncidentEpisode => ("currentIncidentStateId", "incidentStateId"),
            Self::AlertEpisode => ("currentAlertStateId", "alertStateId"),
            Self::ScheduledMaintenance => (
                "currentScheduledMaintenanceStateId",
                "scheduledMaintenanceStateId",
            ),
        }
    }
}

/// Summary descriptor for a CLI-accessible OneUptime resource.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceDescriptor {
    /// Kebab-case CLI command name (e.g. `"incident"`, `"monitor"`).
    pub name: String,
    /// Human-readable singular name.
    pub singular_name: String,
    /// Human-readable plural name.
    pub plural_name: String,
    /// `database` or `analytics`.
    pub model_type: ResourceModelType,
    /// CRUD API path starting with `/` (e.g. `"/incident"`).
    pub api_path: String,
    /// Enabled standard CRUD operations (`list`, `get`, `create`, `update`, `delete`, `count`, `count-by-group`).
    pub operations: Vec<String>,
    /// Extra action subcommands (`acknowledge`, `resolve`, `start`, `end`, `add-note`).
    pub actions: Vec<String>,
    /// Index into `ou_schema_ir::PG_TABLES` (if database model).
    #[serde(skip)]
    pub pg_table: Option<&'static PgTableDescriptor>,
    /// Index into `ou_schema_ir::CH_TABLES` (if analytics model).
    #[serde(skip)]
    pub ch_table: Option<&'static ChTableDescriptor>,
    /// Optional action spec.
    #[serde(skip)]
    pub action_spec: Option<ActionSpecKind>,
}

/// Field description printed by `oneuptime <resource> fields`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldDescription {
    /// Column name.
    pub name: String,
    /// CLI flag (e.g. `"--title"`), or `None` if passed only via `--data`.
    pub flag: Option<String>,
    /// Logical column type.
    pub column_type: String,
    /// Whether required on create.
    pub required: bool,
    /// Allowed write operations (`create`, `update`).
    pub writes: Vec<String>,
}

/// Flags reserved by the CLI that dynamic field flags must never collide with.
pub const CLI_RESERVED_FLAGS: &[&str] = &[
    "api-key", "url", "context", "output", "json", "no-color", "quiet", "version", "help", "data",
    "file",
];

/// Always-selectable columns included on database models.
pub const ALWAYS_SELECTABLE_COLUMNS: &[&str] = &["_id", "createdAt", "updatedAt"];

/// Builds the complete resource catalog from `ou-schema-ir`.
pub fn build_resource_catalog() -> Vec<ResourceDescriptor> {
    let mut resources = Vec::new();
    let mut seen_names = BTreeSet::new();

    for table in ou_schema_ir::PG_TABLES {
        if !table.enable_documentation {
            continue;
        }
        let Some(api_path) = table.crud_api_path else {
            continue;
        };
        let can_read = has_api_key_perm(table.read_permissions());
        let can_create = has_api_key_perm(table.create_permissions());
        let can_update = has_api_key_perm(table.update_permissions());
        let can_delete = has_api_key_perm(table.delete_permissions());
        if !(can_read || can_create || can_update || can_delete) {
            continue;
        }

        let name = command_name_from_api_path(api_path, table.singular_name);
        if !seen_names.insert(name.clone()) {
            continue;
        }

        let mut ops = Vec::new();
        if can_read {
            ops.push("list".to_string());
            ops.push("get".to_string());
        }
        if can_create {
            ops.push("create".to_string());
        }
        if can_update {
            ops.push("update".to_string());
        }
        if can_delete {
            ops.push("delete".to_string());
        }
        if can_read {
            ops.push("count".to_string());
            if !groupable_columns_pg(table).is_empty() {
                ops.push("count-by-group".to_string());
            }
        }

        let action_spec = action_spec_for_path(api_path);
        let actions = action_spec
            .map(|s| s.action_names().iter().map(|a| (*a).to_string()).collect())
            .unwrap_or_default();

        resources.push(ResourceDescriptor {
            name,
            singular_name: table.singular_name.to_string(),
            plural_name: table.plural_name.to_string(),
            model_type: ResourceModelType::Database,
            api_path: api_path.to_string(),
            operations: ops,
            actions,
            pg_table: Some(table),
            ch_table: None,
            action_spec,
        });
    }

    for table in ou_schema_ir::CH_TABLES {
        let Some(api_path) = table.crud_api_path else {
            continue;
        };
        let name = command_name_from_api_path(api_path, table.singular_name);
        if !seen_names.insert(name.clone()) {
            continue;
        }
        resources.push(ResourceDescriptor {
            name,
            singular_name: table.singular_name.to_string(),
            plural_name: table.plural_name.to_string(),
            model_type: ResourceModelType::Analytics,
            api_path: api_path.to_string(),
            operations: vec!["list".to_string(), "get".to_string(), "count".to_string()],
            actions: Vec::new(),
            pg_table: None,
            ch_table: Some(table),
            action_spec: None,
        });
    }

    resources.sort_by(|a, b| a.name.cmp(&b.name));
    resources
}

/// Finds a resource in the catalog by exact command name, singular/plural kebab name, or API path.
pub fn find_resource<'a>(
    catalog: &'a [ResourceDescriptor],
    query: &str,
) -> Option<&'a ResourceDescriptor> {
    let norm = query.trim().to_ascii_lowercase();
    catalog.iter().find(|r| {
        r.name == norm
            || r.api_path
                .trim_start_matches('/')
                .eq_ignore_ascii_case(&norm)
            || to_kebab_case(&r.singular_name) == norm
            || to_kebab_case(&r.plural_name) == norm
    })
}

/// Generates default `select` object for `list` and `get`.
pub fn default_select_for(resource: &ResourceDescriptor) -> Value {
    let mut select = Map::new();
    if let Some(pg) = resource.pg_table {
        for col in ALWAYS_SELECTABLE_COLUMNS {
            select.insert((*col).to_string(), Value::Bool(true));
        }
        for col in pg.columns() {
            if has_api_key_perm(col.read_permissions()) && !col.secret {
                select.insert(col.name.to_string(), Value::Bool(true));
            }
        }
    } else if let Some(ch) = resource.ch_table {
        for col in ch.columns() {
            // Analytics models never request `updatedAt`.
            if col.key != "updatedAt" {
                select.insert(col.key.to_string(), Value::Bool(true));
            }
        }
    }
    Value::Object(select)
}

/// Builds an explicit `select` object from `--fields a,b,rel.name`, validating column names
/// and always including `_id` for database models.
pub fn build_explicit_select(
    resource: &ResourceDescriptor,
    fields_csv: &str,
) -> Result<Value, CliError> {
    let mut select = Map::new();
    if resource.model_type == ResourceModelType::Database {
        select.insert("_id".to_string(), Value::Bool(true));
    }
    let valid_cols = all_column_names(resource);
    let relation_names: BTreeSet<&str> = resource
        .pg_table
        .map(|t| t.relations().iter().map(|r| r.property_name).collect())
        .unwrap_or_default();

    for raw in fields_csv
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some((rel, prop)) = raw.split_once('.') {
            if !relation_names.contains(rel) && !valid_cols.contains(rel) {
                return Err(CliError::new(format!(
                    "Unknown field \"{raw}\" on resource \"{}\". Run `oneuptime {} fields`.",
                    resource.name, resource.name
                )));
            }
            let entry = select
                .entry(rel.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("_id".to_string(), Value::Bool(true));
                obj.insert(prop.to_string(), Value::Bool(true));
            }
        } else if relation_names.contains(raw) {
            select.insert(raw.to_string(), json!({ "_id": true, "name": true }));
        } else if valid_cols.contains(raw) || raw == "_id" {
            select.insert(raw.to_string(), Value::Bool(true));
        } else {
            return Err(CliError::new(format!(
                "Unknown field \"{raw}\" on resource \"{}\". Run `oneuptime {} fields`.",
                resource.name, resource.name
            )));
        }
    }

    Ok(Value::Object(select))
}

/// Calls a read/list closure using `default_select`, automatically stripping any column
/// rejected with `"permissions to select on - <col>"` up to 25 retries.
pub async fn read_with_auto_strip<F, Fut>(
    mut select: Value,
    explicit_fields: bool,
    mut f: F,
) -> Result<(Value, Vec<String>), CliError>
where
    F: FnMut(Value) -> Fut,
    Fut: std::future::Future<Output = Result<Value, CliError>>,
{
    let mut stripped = Vec::new();
    for _ in 0..25 {
        match f(select.clone()).await {
            Ok(v) => return Ok((v, stripped)),
            Err(err) if !explicit_fields => {
                if let Some(col) = extract_disallowed_select_column(&err.message) {
                    if let Some(map) = select.as_object_mut() {
                        if map.remove(&col).is_some() {
                            stripped.push(col);
                            continue;
                        }
                    }
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        }
    }
    Err(CliError::new(
        "Exceeded maximum retries stripping restricted select columns.",
    ))
}

/// Extracts `<col>` from `"permissions to select on - <col>"` API error messages.
pub fn extract_disallowed_select_column(msg: &str) -> Option<String> {
    let marker = "permissions to select on - ";
    let idx = msg.find(marker)?;
    let rest = &msg[idx + marker.len()..];
    let col: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if col.is_empty() {
        None
    } else {
        Some(col)
    }
}

/// Lists groupable columns for `count-by-group` on a PostgreSQL model.
pub fn groupable_columns_pg(table: &PgTableDescriptor) -> Vec<&'static str> {
    table
        .columns()
        .iter()
        .filter(|c| {
            has_api_key_perm(c.read_permissions())
                && !c.secret
                && matches!(
                    c.column_type.unwrap_or(""),
                    "ObjectID"
                        | "Entity"
                        | "Boolean"
                        | "ShortText"
                        | "Name"
                        | "Number"
                        | "VeryLongText"
                        | ""
                )
                && matches!(
                    c.sql_type,
                    "uuid" | "varchar" | "boolean" | "integer" | "bigint" | "text"
                )
        })
        .map(|c| c.name)
        .collect()
}

/// Describes all fields of a resource for `oneuptime <resource> fields`.
pub fn describe_fields(resource: &ResourceDescriptor) -> Vec<FieldDescription> {
    if let Some(pg) = resource.pg_table {
        return pg
            .columns()
            .iter()
            .map(|c| {
                let mut writes = Vec::new();
                if has_api_key_perm(c.create_permissions()) {
                    writes.push("create".to_string());
                }
                if has_api_key_perm(c.update_permissions()) {
                    writes.push("update".to_string());
                }
                let flag = field_flag_name(c);
                FieldDescription {
                    name: c.name.to_string(),
                    flag,
                    column_type: c.column_type.unwrap_or(c.sql_type).to_string(),
                    required: c.required,
                    writes,
                }
            })
            .collect();
    }
    if let Some(ch) = resource.ch_table {
        return ch
            .columns()
            .iter()
            .map(|c: &ChColumnDescriptor| FieldDescription {
                name: c.key.to_string(),
                flag: None,
                column_type: c.column_type.to_string(),
                required: c.required,
                writes: Vec::new(),
            })
            .collect();
    }
    Vec::new()
}

/// Coerces a CLI string value for a column type (`Boolean`, `Number`, `Date`, `EntityArray`, `JSON`, `ObjectID`, etc.).
pub fn coerce_field_value(col_type: &str, raw: &str) -> Result<Value, CliError> {
    match col_type {
        "Boolean" => match raw.trim().to_ascii_lowercase().as_str() {
            "" | "true" | "yes" | "1" | "on" => Ok(Value::Bool(true)),
            "false" | "no" | "0" | "off" => Ok(Value::Bool(false)),
            other => Err(CliError::new(format!(
                "Invalid boolean value \"{other}\". Use true/false, yes/no, 1/0, or on/off."
            ))),
        },
        "Number" | "PositiveNumber" | "Port" => {
            let n: f64 = raw
                .trim()
                .parse()
                .map_err(|_| CliError::new(format!("Invalid numeric value \"{raw}\".")))?;
            if !n.is_finite() {
                return Err(CliError::new(format!("Invalid numeric value \"{raw}\".")));
            }
            if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
                Ok(Value::Number((n as i64).into()))
            } else {
                serde_json::Number::from_f64(n)
                    .map(Value::Number)
                    .ok_or_else(|| CliError::new(format!("Invalid numeric value \"{raw}\".")))
            }
        }
        "Date" => {
            let dt = chrono::DateTime::parse_from_rfc3339(raw.trim()).map_err(|_| {
                CliError::new(format!(
                    "Invalid ISO-8601 date \"{raw}\" (expected e.g. 2026-12-11T00:00:00Z)."
                ))
            })?;
            Ok(Value::String(dt.with_timezone(&chrono::Utc).to_rfc3339()))
        }
        "ObjectID" | "Entity" => {
            let trimmed = raw.trim();
            uuid::Uuid::parse_str(trimmed)
                .map_err(|_| CliError::new(format!("Invalid UUID \"{trimmed}\".")))?;
            Ok(Value::String(trimmed.to_string()))
        }
        "EntityArray" => {
            let ids: Vec<String> = if raw.trim().starts_with('[') {
                serde_json::from_str(raw)
                    .map_err(|e| CliError::new(format!("Invalid JSON array: {e}")))?
            } else {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            };
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                uuid::Uuid::parse_str(&id)
                    .map_err(|_| CliError::new(format!("Invalid UUID \"{id}\".")))?;
                out.push(json!({ "_id": id }));
            }
            Ok(Value::Array(out))
        }
        "JSON" | "MonitorSteps" => {
            serde_json::from_str(raw).map_err(|e| CliError::new(format!("Invalid JSON: {e}")))
        }
        "Permission" => {
            let trimmed = raw.trim();
            if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
                if let Ok(unwrapped) = serde_json::from_str::<String>(trimmed) {
                    return Ok(Value::String(unwrapped));
                }
            }
            Ok(Value::String(trimmed.to_string()))
        }
        _ => Ok(Value::String(raw.to_string())),
    }
}

/// Validates and builds `miscDataProps` for `custom-role delete` choice flags.
pub fn build_custom_role_delete_choices(
    deleted_id: &str,
    workflows_run_as: Option<&str>,
    custom_role_id: Option<&str>,
) -> Result<Option<Value>, CliError> {
    let Some(raw_mode) = workflows_run_as else {
        if custom_role_id.is_some() {
            return Err(CliError::new(
                "--workflows-run-as-custom-role-id requires --workflows-run-as CustomRole.",
            ));
        }
        return Ok(None);
    };

    let normalized: String = raw_mode
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();

    match normalized.as_str() {
        "projectowner" => Err(CliError::new(
            "Workflows cannot run as ProjectOwner when deleting a custom role. Use Default or CustomRole.",
        )),
        "default" => {
            if custom_role_id.is_some() {
                return Err(CliError::new(
                    "--workflows-run-as-custom-role-id is only allowed with --workflows-run-as CustomRole.",
                ));
            }
            Ok(Some(json!({ "workflowsRunAs": "Default" })))
        }
        "customrole" => {
            let Some(replacement) = custom_role_id.map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(CliError::new(
                    "--workflows-run-as CustomRole requires --workflows-run-as-custom-role-id <id>.",
                ));
            };
            uuid::Uuid::parse_str(replacement)
                .map_err(|_| CliError::new(format!("Invalid replacement role UUID \"{replacement}\".")))?;
            if replacement.eq_ignore_ascii_case(deleted_id) {
                return Err(CliError::new(
                    "Replacement custom role ID cannot be the same as the role being deleted.",
                ));
            }
            Ok(Some(json!({
                "workflowsRunAs": "CustomRole",
                "workflowsRunAsCustomRoleId": replacement,
            })))
        }
        _ => Err(CliError::new(format!(
            "Invalid --workflows-run-as value \"{raw_mode}\". Use Default or CustomRole."
        ))),
    }
}

/// Resolves a user's email address to their user ID via `POST /api/team-member/get-list`.
pub async fn resolve_user_id_by_email(
    client: &ApiClient,
    email: &str,
) -> Result<Option<String>, CliError> {
    let needle = email.trim().to_ascii_lowercase();
    let resp = client
        .list(
            "/team-member",
            json!({}),
            json!({ "_id": true, "user": { "_id": true, "email": true } }),
            0,
            100,
            json!({}),
        )
        .await?;
    let Some(rows) = resp.body.get("data").and_then(Value::as_array) else {
        return Ok(None);
    };
    for row in rows {
        let user = row.get("user").and_then(Value::as_object);
        let row_email = user
            .and_then(|u| u.get("email"))
            .and_then(|e| e.get("value").or(Some(e)))
            .and_then(Value::as_str);
        if let Some(re) = row_email {
            if re.trim().eq_ignore_ascii_case(&needle) {
                if let Some(uid) = user.and_then(|u| u.get("_id")).and_then(Value::as_str) {
                    return Ok(Some(uid.to_string()));
                }
            }
        }
    }
    Ok(None)
}

/// Parses a friendly ID (`INC-18`, `ALT-12`, `IE-4`, `AE-7`, `SM-5`, `#18`, `18`) into its
/// numeric sequence number if it is not already a UUID.
pub fn parse_friendly_number(spec: ActionSpecKind, input: &str) -> Option<u64> {
    let trimmed = input.trim();
    if uuid::Uuid::parse_str(trimmed).is_ok() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('#') {
        return rest.parse::<u64>().ok();
    }
    if let Ok(n) = trimmed.parse::<u64>() {
        return Some(n);
    }
    let upper = trimmed.to_ascii_uppercase();
    let prefix = format!("{}-", spec.friendly_prefix());
    upper
        .strip_prefix(&prefix)
        .and_then(|rest| rest.parse::<u64>().ok())
}

/// Parsed dynamic field flags and `--*-email` companion flags.
#[derive(Debug, Default, Clone)]
pub struct ParsedFieldFlags {
    /// Standard coerced column values keyed by database column name.
    pub fields: BTreeMap<String, Value>,
    /// Email companion values keyed by flag name (without leading `--`).
    pub email_fields: BTreeMap<String, String>,
}

/// Parses `--key value` / `--key=value` dynamic field flags from trailing arguments on
/// `<resource> create` and `<resource> update`.
pub fn parse_dynamic_field_flags(
    resource: &ResourceDescriptor,
    raw_args: &[String],
) -> Result<ParsedFieldFlags, CliError> {
    let Some(pg) = resource.pg_table else {
        if raw_args.is_empty() {
            return Ok(ParsedFieldFlags::default());
        }
        return Err(CliError::new(
            "Dynamic field flags are only supported for database resources.",
        ));
    };

    let mut flag_to_col: BTreeMap<String, &PgColumnDescriptor> = BTreeMap::new();
    for col in pg.columns() {
        if let Some(flag) = field_flag_name(col) {
            flag_to_col.insert(flag, col);
        }
    }

    let mut fields = BTreeMap::new();
    let mut email_fields = BTreeMap::new();
    let mut i = 0;
    while i < raw_args.len() {
        let token = &raw_args[i];
        if !token.starts_with("--") {
            return Err(CliError::new(format!("Unexpected argument \"{token}\".")));
        }
        let (flag_name, inline_val) = match token.split_once('=') {
            Some((k, v)) => (k.to_string(), Some(v.to_string())),
            None => (token.clone(), None),
        };
        let bare = flag_name.trim_start_matches("--");
        if bare.ends_with("-email") {
            let val = match inline_val {
                Some(v) => v,
                None => {
                    i += 1;
                    raw_args
                        .get(i)
                        .cloned()
                        .ok_or_else(|| CliError::new(format!("Missing value for {flag_name}.")))?
                }
            };
            email_fields.insert(bare.to_string(), val);
            i += 1;
            continue;
        }
        let Some(col) = flag_to_col.get(&flag_name).copied() else {
            return Err(CliError::new(format!(
                "Unknown option \"{flag_name}\" for resource \"{}\". Run `oneuptime {} fields`.",
                resource.name, resource.name
            )));
        };
        let col_type = col.column_type.unwrap_or(col.sql_type);
        let raw_val = if let Some(v) = inline_val {
            v
        } else if col_type == "Boolean" {
            match raw_args.get(i + 1) {
                Some(next) if !next.starts_with('-') => {
                    i += 1;
                    next.clone()
                }
                _ => "true".to_string(),
            }
        } else {
            i += 1;
            raw_args
                .get(i)
                .cloned()
                .ok_or_else(|| CliError::new(format!("Missing value for {flag_name}.")))?
        };
        let coerced = coerce_field_value(col_type, &raw_val)?;
        fields.insert(col.name.to_string(), coerced);
        i += 1;
    }

    Ok(ParsedFieldFlags {
        fields,
        email_fields,
    })
}

fn has_api_key_perm(perms: &[&str]) -> bool {
    !perms.is_empty() && perms.iter().any(|p| *p != "CurrentUser")
}

fn field_flag_name(col: &PgColumnDescriptor) -> Option<String> {
    if matches!(col.name, "projectId" | "createdByUserId" | "_id") {
        return None;
    }
    if col.computed || col.server_owned == Some("always") {
        return None;
    }
    if !(has_api_key_perm(col.create_permissions()) || has_api_key_perm(col.update_permissions())) {
        return None;
    }
    let kebab = to_kebab_case(col.name);
    if CLI_RESERVED_FLAGS.contains(&kebab.as_str()) || kebab.starts_with("no-") {
        return None;
    }
    Some(format!("--{kebab}"))
}

fn all_column_names(resource: &ResourceDescriptor) -> BTreeSet<&'static str> {
    if let Some(pg) = resource.pg_table {
        return pg.columns().iter().map(|c| c.name).collect();
    }
    if let Some(ch) = resource.ch_table {
        return ch.columns().iter().map(|c| c.key).collect();
    }
    BTreeSet::new()
}

fn command_name_from_api_path(api_path: &str, fallback_singular: &str) -> String {
    let trimmed = api_path.trim().trim_matches('/');
    if !trimmed.is_empty() && !trimmed.contains('/') {
        return trimmed.to_ascii_lowercase();
    }
    to_kebab_case(fallback_singular)
}

fn action_spec_for_path(api_path: &str) -> Option<ActionSpecKind> {
    match api_path {
        "/incident" => Some(ActionSpecKind::Incident),
        "/alert" => Some(ActionSpecKind::Alert),
        "/incident-episode" => Some(ActionSpecKind::IncidentEpisode),
        "/alert-episode" => Some(ActionSpecKind::AlertEpisode),
        "/scheduled-maintenance" => Some(ActionSpecKind::ScheduledMaintenance),
        _ => None,
    }
}

/// Converts CamelCase / spaces to kebab-case (`incidentSeverityId` -> `incident-severity-id`).
pub fn to_kebab_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    let mut prev_lower_or_digit = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() {
                if prev_lower_or_digit && !out.ends_with('-') {
                    out.push('-');
                }
                out.push(ch.to_ascii_lowercase());
                prev_lower_or_digit = false;
            } else {
                out.push(ch);
                prev_lower_or_digit = true;
            }
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
            prev_lower_or_digit = false;
        }
    }
    out.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_ir_catalog_discovers_hundreds_of_resources() -> Result<(), Box<dyn std::error::Error>>
    {
        let catalog = build_resource_catalog();
        assert!(
            catalog.len() > 250,
            "expected >250 resources, got {}",
            catalog.len()
        );

        let inc = find_resource(&catalog, "incident").ok_or("missing incident")?;
        assert_eq!(inc.api_path, "/incident");
        assert_eq!(inc.model_type, ResourceModelType::Database);
        assert!(inc.operations.contains(&"list".to_string()));
        assert!(inc.operations.contains(&"count-by-group".to_string()));
        assert_eq!(inc.actions, vec!["acknowledge", "resolve", "add-note"]);
        assert!(inc
            .action_spec
            .is_some_and(ActionSpecKind::supports_public_note));

        let alert = find_resource(&catalog, "alert").ok_or("missing alert")?;
        assert!(alert.action_spec.is_some_and(|s| !s.supports_public_note()));

        let sm = find_resource(&catalog, "scheduled-maintenance").ok_or("missing sm")?;
        assert_eq!(sm.actions, vec!["start", "end", "add-note"]);

        // Select fields & explicit --fields validation
        let def_sel = default_select_for(inc);
        assert_eq!(def_sel["_id"], true);
        let exp_sel = build_explicit_select(inc, "title,currentIncidentState.name")?;
        assert_eq!(exp_sel["_id"], true);
        assert_eq!(exp_sel["title"], true);
        assert_eq!(exp_sel["currentIncidentState"]["name"], true);
        assert!(build_explicit_select(inc, "doesNotExist").is_err());

        // Analytics resource never selects updatedAt
        let analytics = catalog
            .iter()
            .find(|r| r.model_type == ResourceModelType::Analytics)
            .ok_or("missing analytics resource")?;
        let a_sel = default_select_for(analytics);
        assert!(a_sel.get("updatedAt").is_none());
        assert!(!describe_fields(analytics).is_empty());
        assert!(!describe_fields(inc).is_empty());

        Ok(())
    }

    #[test]
    fn field_coercion_delete_choices_and_friendly_numbers() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(coerce_field_value("Boolean", "yes")?, Value::Bool(true));
        assert_eq!(coerce_field_value("Boolean", "off")?, Value::Bool(false));
        assert!(coerce_field_value("Boolean", "maybe").is_err());
        assert_eq!(coerce_field_value("Number", "42")?, json!(42));
        assert_eq!(coerce_field_value("Number", "3.5")?, json!(3.5));
        assert!(coerce_field_value("Number", "NaN").is_err());
        assert!(coerce_field_value("Date", "2026-12-11T00:00:00Z")?.is_string());
        assert!(coerce_field_value("Date", "bad-date").is_err());
        let uid = "11111111-1111-4111-8111-111111111111";
        assert_eq!(coerce_field_value("ObjectID", uid)?, json!(uid));
        assert!(coerce_field_value("ObjectID", "not-a-uuid").is_err());
        assert_eq!(
            coerce_field_value("EntityArray", uid)?,
            json!([{ "_id": uid }])
        );
        assert_eq!(
            coerce_field_value("EntityArray", &format!("[\"{uid}\"]"))?,
            json!([{ "_id": uid }])
        );
        assert_eq!(coerce_field_value("JSON", "{\"a\":1}")?, json!({ "a": 1 }));
        assert_eq!(
            coerce_field_value("Permission", "\"IncidentMember\"")?,
            json!("IncidentMember")
        );

        // Delete choices
        let uid2 = "22222222-2222-4222-8222-222222222222";
        assert_eq!(build_custom_role_delete_choices(uid, None, None)?, None);
        assert!(build_custom_role_delete_choices(uid, None, Some(uid2)).is_err());
        assert!(build_custom_role_delete_choices(uid, Some("ProjectOwner"), None).is_err());
        assert!(build_custom_role_delete_choices(uid, Some("Default"), Some(uid2)).is_err());
        assert_eq!(
            build_custom_role_delete_choices(uid, Some("default"), None)?,
            Some(json!({ "workflowsRunAs": "Default" }))
        );
        assert!(build_custom_role_delete_choices(uid, Some("CustomRole"), None).is_err());
        assert!(build_custom_role_delete_choices(uid, Some("CustomRole"), Some(uid)).is_err());
        assert_eq!(
            build_custom_role_delete_choices(uid, Some("custom_role"), Some(uid2))?,
            Some(json!({
                "workflowsRunAs": "CustomRole",
                "workflowsRunAsCustomRoleId": uid2
            }))
        );

        // Friendly numbers
        assert_eq!(
            parse_friendly_number(ActionSpecKind::Incident, "INC-18"),
            Some(18)
        );
        assert_eq!(
            parse_friendly_number(ActionSpecKind::Alert, "alt-42"),
            Some(42)
        );
        assert_eq!(
            parse_friendly_number(ActionSpecKind::Incident, "#9"),
            Some(9)
        );
        assert_eq!(
            parse_friendly_number(ActionSpecKind::Incident, "7"),
            Some(7)
        );
        assert_eq!(parse_friendly_number(ActionSpecKind::Incident, uid), None);

        // Auto-strip column extraction
        assert_eq!(
            extract_disallowed_select_column(
                "You do not have permissions to select on - secretKey"
            ),
            Some("secretKey".to_string())
        );
        assert_eq!(to_kebab_case("incidentSeverityId"), "incident-severity-id");

        // Exercise all 5 ActionSpecKind metadata methods
        for spec in [
            ActionSpecKind::Incident,
            ActionSpecKind::Alert,
            ActionSpecKind::IncidentEpisode,
            ActionSpecKind::AlertEpisode,
            ActionSpecKind::ScheduledMaintenance,
        ] {
            assert!(!spec.action_names().is_empty());
            assert!(!spec.friendly_prefix().is_empty());
            assert!(!spec.parent_id_field().is_empty());
            assert!(!spec.state_id_field().0.is_empty());
            assert!(!spec.related_api_paths().0.is_empty());
        }

        // Dynamic field flags parsing (inline =, boolean bare flag, email companion, errors)
        let catalog = build_resource_catalog();
        let inc = find_resource(&catalog, "incident").ok_or("missing incident")?;
        let parsed = parse_dynamic_field_flags(
            inc,
            &[
                "--title=Test".into(),
                "--user-email".into(),
                "a@b.com".into(),
            ],
        )?;
        assert_eq!(parsed.fields.get("title"), Some(&json!("Test")));
        assert_eq!(
            parsed.email_fields.get("user-email").map(String::as_str),
            Some("a@b.com")
        );
        assert!(parse_dynamic_field_flags(inc, &["positional".into()]).is_err());
        assert!(parse_dynamic_field_flags(inc, &["--no-such-flag".into(), "x".into()]).is_err());
        assert!(parse_dynamic_field_flags(inc, &["--title".into()]).is_err());
        let analytics = catalog
            .iter()
            .find(|r| r.model_type == ResourceModelType::Analytics)
            .ok_or("missing analytics")?;
        assert!(parse_dynamic_field_flags(analytics, &["--x".into(), "1".into()]).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn auto_strip_retries_and_removes_disallowed_columns(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut calls = 0usize;
        let (val, stripped) =
            read_with_auto_strip(json!({ "_id": true, "secretCol": true }), false, |sel| {
                calls += 1;
                async move {
                    if sel.get("secretCol").is_some() {
                        Err(CliError::api(
                            422,
                            "API Key does not have permissions to select on - secretCol",
                        ))
                    } else {
                        Ok(json!({ "data": [{ "_id": "1" }] }))
                    }
                }
            })
            .await?;
        assert_eq!(calls, 2);
        assert_eq!(stripped, vec!["secretCol"]);
        assert_eq!(val["data"][0]["_id"], "1");

        // Explicit --fields never auto-strips
        let explicit_err = read_with_auto_strip(json!({ "secretCol": true }), true, |_| async {
            Err(CliError::api(
                422,
                "API Key does not have permissions to select on - secretCol",
            ))
        })
        .await;
        assert!(explicit_err.is_err());
        Ok(())
    }
}
