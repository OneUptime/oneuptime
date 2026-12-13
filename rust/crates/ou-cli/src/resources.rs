//! Dynamic resource catalog derived directly from `ou-schema-ir`, plus field flag
//! parsing, select-field generation, person email resolution, and delete choices
//! matching `packages/CLI` (`#13728`).

use crate::client::ApiClient;
use crate::commander::{Given, Parsed};
use crate::error::CliError;
use ou_schema_ir::{
    ChColumnDescriptor, ChTableDescriptor, PgColumnDescriptor, PgRelationDescriptor,
    PgTableDescriptor,
};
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

    /// The columns a friendly ID is read from, and an example of one, as
    /// `FRIENDLY_ID_COLUMNS` in `packages/CLI/Commands/ActionCommands.ts` names them.
    pub fn friendly_id_columns(self) -> FriendlyIdColumns {
        let (with_prefix_column, number_column, example) = match self {
            Self::Incident => ("incidentNumberWithPrefix", "incidentNumber", "INC-18"),
            Self::Alert => ("alertNumberWithPrefix", "alertNumber", "ALT-12"),
            Self::IncidentEpisode => ("episodeNumberWithPrefix", "episodeNumber", "IE-4"),
            Self::AlertEpisode => ("episodeNumberWithPrefix", "episodeNumber", "AE-7"),
            Self::ScheduledMaintenance => (
                "scheduledMaintenanceNumberWithPrefix",
                "scheduledMaintenanceNumber",
                "SM-5",
            ),
        };
        FriendlyIdColumns {
            with_prefix_column,
            number_column,
            example,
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
    // Keyed by command name, so the catalog is sorted by it; the first table to claim a name keeps it.
    let mut resources: BTreeMap<String, ResourceDescriptor> = BTreeMap::new();

    for table in ou_schema_ir::PG_TABLES {
        let Some(api_path) = table.crud_api_path.filter(|_| table.enable_documentation) else {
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

        resources
            .entry(name.clone())
            .or_insert_with(|| ResourceDescriptor {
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
        resources
            .entry(name.clone())
            .or_insert_with(|| ResourceDescriptor {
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

    resources.into_values().collect()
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
    let columns: Vec<&str> = match (resource.pg_table, resource.ch_table) {
        (Some(pg), _) => ALWAYS_SELECTABLE_COLUMNS
            .iter()
            .copied()
            .chain(
                pg.columns()
                    .iter()
                    .filter(|c| has_api_key_perm(c.read_permissions()) && !c.secret)
                    .map(|c| c.name),
            )
            .collect(),
        // Analytics models never request `updatedAt`.
        (None, Some(ch)) => ch
            .columns()
            .iter()
            .map(|c| c.key)
            .filter(|key| *key != "updatedAt")
            .collect(),
        (None, None) => Vec::new(),
    };
    Value::Object(
        columns
            .into_iter()
            .map(|c| (c.to_string(), Value::Bool(true)))
            .collect(),
    )
}

/// The select `--fields` asks for, as `generateSelectFromFields` in
/// `packages/CLI/Utils/SelectFieldGenerator.ts` builds it: `_id`, then each field named. An
/// analytics field is named whole; a database field by what comes before its first dot, a
/// relation's records then read with their ID and the field after that dot, or their name.
pub fn build_explicit_select(
    resource: &ResourceDescriptor,
    fields_csv: &str,
) -> Result<Value, CliError> {
    let names: Vec<&str> = fields_csv
        .split(',')
        .map(ou_config::js::trim)
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        return Err(CliError::new(format!(
            "--fields takes field names separated by commas. `oneuptime {} fields` lists them.",
            resource.name
        )));
    }
    let unknown_field = |field: &str| {
        CliError::new(format!(
            "The {name} resource has no field \"{field}\". `oneuptime {name} fields` lists them.",
            name = resource.name
        ))
    };
    let mut select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let valid_cols = all_column_names(resource);
    if resource.model_type == ResourceModelType::Analytics {
        for name in names {
            if !valid_cols.contains(name) {
                return Err(unknown_field(name));
            }
            select.insert(name.to_string(), Value::Bool(true));
        }
        return Ok(Value::Object(select));
    }
    let relations: BTreeMap<&str, &PgRelationDescriptor> = resource
        .pg_table
        .into_iter()
        .flat_map(PgTableDescriptor::relations)
        .map(|r| (r.property_name, r))
        .collect();
    let mut related: BTreeMap<&str, Map<String, Value>> = BTreeMap::new();
    for name in names {
        // `const [field, nested] = name.split(".")`: what follows a second dot is not read.
        let mut parts = name.split('.');
        let field = parts.next().unwrap_or_default();
        let nested = parts.next();
        if let Some(relation) = relations.get(field) {
            // A relation's records come with their ID and name, or with the field a dot names.
            let shown = nested.or_else(|| relation_name_column(relation));
            related
                .entry(field)
                .or_insert_with(|| Map::from_iter([("_id".to_string(), Value::Bool(true))]))
                .extend(shown.map(|column| (column.to_string(), Value::Bool(true))));
        } else if valid_cols.contains(field) {
            // A dot after a column that is no relation names nothing more to read.
            select.insert(field.to_string(), Value::Bool(true));
        } else {
            return Err(unknown_field(field));
        }
    }
    select.extend(
        related
            .into_iter()
            .map(|(field, columns)| (field.to_string(), Value::Object(columns))),
    );
    Ok(Value::Object(select))
}

/// The column a relation's records are shown by, as `getNameColumn` in `TerraformSchema.ts`
/// picks it: the related model's display name column when the table has it, otherwise its
/// `name`, `title` or `displayName`.
fn relation_name_column(relation: &PgRelationDescriptor) -> Option<&'static str> {
    let target = ou_schema_ir::find_pg_table(relation.target_table)?;
    target
        .display_name_column
        .into_iter()
        .chain(["name", "title", "displayName"])
        .find(|column| target.find_column(column).is_some())
}

/// How many refused columns a read leaves out before giving up.
const MAX_SELECT_RETRIES: usize = 25;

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
    loop {
        let err = match f(select.clone()).await {
            Ok(v) => return Ok((v, stripped)),
            Err(err) => err,
        };
        strip_refused_column(&mut select, explicit_fields, err, &mut stripped)?;
    }
}

/// After a failed read, leaves the column the error refused out of `select` and records it.
/// Gives the error back when it refuses no column still selected or the fields were chosen
/// with `--fields`, and gives up once [`MAX_SELECT_RETRIES`] columns have been left out.
fn strip_refused_column(
    select: &mut Value,
    explicit_fields: bool,
    err: CliError,
    stripped: &mut Vec<String>,
) -> Result<(), CliError> {
    let refused = if explicit_fields {
        None
    } else {
        extract_disallowed_select_column(&err.message)
    };
    let Some(column) = refused.filter(|column| {
        select
            .as_object_mut()
            .is_some_and(|map| map.remove(column).is_some())
    }) else {
        return Err(err);
    };
    stripped.push(column);
    if stripped.len() >= MAX_SELECT_RETRIES {
        return Err(CliError::new(
            "Exceeded maximum retries stripping restricted select columns.",
        ));
    }
    Ok(())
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
    Some(col).filter(|col| !col.is_empty())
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
                .ok()
                .filter(|n: &f64| n.is_finite())
                .ok_or_else(|| CliError::new(format!("Invalid numeric value \"{raw}\".")))?;
            if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
                Ok(Value::Number((n as i64).into()))
            } else {
                // Finite, so a JSON number.
                Ok(Value::from(n))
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
            // A JSON string literal is unquoted; anything else is taken as written.
            let trimmed = raw.trim();
            Ok(Value::String(
                serde_json::from_str::<String>(trimmed).unwrap_or_else(|_| trimmed.to_string()),
            ))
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

/// The user ID of the member or invitee of the key's project with this address, or `None`
/// when nobody in the project has it, as `findPersonIdByEmail` in
/// `packages/CLI/Utils/People.ts` finds it: the members with that address
/// (`POST /api/team-member/get-list`, oldest first, at most 100), and the first whose
/// address matches exactly, in any case. A refusal says what the key needs.
pub async fn find_person_id_by_email(
    client: &ApiClient,
    email: &str,
) -> Result<Option<String>, CliError> {
    let needle = normalize_person_email(email);
    let resp = client
        .list(
            "/team-member",
            json!({ "user": { "email": needle } }),
            json!({ "_id": true, "userId": true, "user": { "_id": true, "email": true } }),
            0,
            100,
            json!({ "createdAt": "ASC" }),
        )
        .await
        .map_err(|error| {
            CliError::new(format!(
                "The CLI finds {email} among this project's members and invitees, and could not: {} It reads them as the project's team members, so the key needs a permission that may read those, such as Project Member, Project Admin or Read Teams. Or name the person by user ID instead.",
                error.message
            ))
        })?;
    let rows = match &resp.body {
        Value::Array(rows) => rows.as_slice(),
        body => body
            .get("data")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice),
    };
    Ok(rows.iter().find_map(|member| {
        let user = member.get("user");
        if normalize_person_email(api_string(user.and_then(|u| u.get("email")))) != needle {
            return None;
        }
        [
            api_string(member.get("userId")),
            api_string(user.and_then(|u| u.get("_id"))),
        ]
        .into_iter()
        .find(|id| !id.is_empty())
        .map(str::to_string)
    }))
}

/// `normalizePersonEmail`: trimmed, in lower case.
pub fn normalize_person_email(email: &str) -> String {
    ou_config::js::trim(email).to_lowercase()
}

/// A string the API may wrap: `"x"`, `{"_type": …, "value": "x"}` or `{"_id": "x"}`
/// (`apiString` in `People.ts`); empty for anything else.
fn api_string(value: Option<&Value>) -> &str {
    match value {
        Some(Value::String(s)) => s,
        Some(Value::Object(map)) => map
            .get("value")
            .and_then(Value::as_str)
            .or_else(|| map.get("_id").and_then(Value::as_str))
            .unwrap_or(""),
        _ => "",
    }
}

/// The columns of a record's friendly ID: `INC-18` in one, `18` in the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FriendlyIdColumns {
    pub with_prefix_column: &'static str,
    pub number_column: &'static str,
    pub example: &'static str,
}

/// Whether `id` is a UUID as `ObjectID.isValidUUID` reads one: 8-4-4-4-12 hex digits, of
/// either case.
pub fn is_valid_uuid(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The query `resolveRecordId` finds a record by its trimmed friendly ID with: `INC-18`
/// (`/^[A-Za-z][A-Za-z0-9]*-\d+$/`) by the prefixed column, upper-cased; `18` or `#18` by
/// the number column, when above 0. `None` for anything else.
pub fn friendly_id_query(columns: FriendlyIdColumns, trimmed: &str) -> Option<Value> {
    let all_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let is_prefixed = trimmed.split_once('-').is_some_and(|(prefix, number)| {
        prefix.starts_with(|ch: char| ch.is_ascii_alphabetic())
            && prefix.bytes().all(|b| b.is_ascii_alphanumeric())
            && all_digits(number)
    });
    if is_prefixed {
        return Some(json!({ columns.with_prefix_column: trimmed.to_ascii_uppercase() }));
    }
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !all_digits(digits) {
        return None;
    }
    // `Number.parseInt`: past what a u64 holds, the nearest double, and past that, Infinity.
    let number = match digits.parse::<u64>() {
        Ok(number) => Value::from(number),
        Err(_) => digits
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map(Value::from)?,
    };
    (number.as_f64() > Some(0.0)).then(|| json!({ columns.number_column: number }))
}

/// Parsed dynamic field flags.
#[derive(Debug, Default, Clone)]
pub struct ParsedFieldFlags {
    /// Coerced column values keyed by database column name, and the people the person
    /// flags name by address, under their companion's name (`userEmail`, `ownerUserEmails`).
    pub fields: BTreeMap<String, Value>,
}

/// A column that names a person, or people, by user ID, which a create or an update may name
/// by email address instead, as `getCliFieldFlags`'s `person` in
/// `packages/Common/Utils/DeveloperDocs/CliCommands.ts` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonField {
    /// The column: `userId`, `ownerUsers`.
    pub column_name: &'static str,
    /// Its flag: `--user-id`, `--owner-users`.
    pub flag: String,
    /// The companion naming them by address, in `--data`: `userEmail`, `ownerUserEmails`.
    pub email_column_name: String,
    /// The companion's flag: `--user-email`, `--owner-user-emails`.
    pub email_flag: String,
    /// Whether the column names a set of people.
    pub is_list: bool,
    /// Whether someone nobody in the project has the address of is invited by it.
    pub invites_by_email: bool,
}

/// The model whose records are people (`PERSON_TABLE_NAME`).
const PERSON_TABLE_NAME: &str = "User";

/// The person columns whose companion invites rather than finds (`INVITED_BY_EMAIL`).
const INVITED_BY_EMAIL: &[(&str, &str)] = &[("TeamMember", "userId")];

/// `getPersonEmailColumnName`: `userId` -> `userEmail`, `ownerUsers` -> `ownerUserEmails`.
pub fn person_email_column_name(column_name: &str, is_list: bool) -> String {
    let (suffix, replacement, otherwise) = if is_list {
        ("Users", "UserEmails", "Emails")
    } else {
        ("Id", "Email", "Email")
    };
    match column_name.strip_suffix(suffix) {
        Some(stem) if !stem.is_empty() => format!("{stem}{replacement}"),
        _ => format!("{column_name}{otherwise}"),
    }
}

/// `isCliFieldFlagAllowed`: no flag the CLI uses itself, and none Commander reads as a
/// negation.
fn is_field_flag_allowed(kebab: &str) -> bool {
    !CLI_RESERVED_FLAGS.contains(&kebab) && !kebab.starts_with("no-")
}

/// The columns of a resource that name people: one by a relation to a User whose column has
/// a flag, or a set of them by a many-to-many relation to Users; each with the companion that
/// names them by email address, when its flag is one a field may take.
pub fn person_fields(resource: &ResourceDescriptor) -> Vec<PersonField> {
    let Some(pg) = resource.pg_table else {
        return Vec::new();
    };
    pg.relations()
        .iter()
        .filter(|relation| relation.target_table == PERSON_TABLE_NAME)
        .filter_map(|relation| {
            let is_list = relation.relation_type == "many-to-many";
            let (column_name, flag) = if is_list {
                let kebab = to_kebab_case(relation.property_name);
                (relation.property_name, format!("--{kebab}"))
            } else {
                let column = pg.find_column(relation.join_column?)?;
                (column.name, field_flag_name(column)?)
            };
            let email_column_name = person_email_column_name(column_name, is_list);
            Some(PersonField {
                column_name,
                flag,
                email_flag: format!("--{}", to_kebab_case(&email_column_name)),
                email_column_name,
                is_list,
                invites_by_email: INVITED_BY_EMAIL.contains(&(pg.table_name, column_name)),
            })
        })
        // Only flags a field may take: the person's, and its companion's.
        .filter(|person| {
            [&person.flag, &person.email_flag]
                .iter()
                .all(|flag| is_field_flag_allowed(&flag[2..]))
        })
        .collect()
}

/// The fields a create's or an update's field flags give, as `readFieldFlags` reads what
/// commander read: each column's value coerced from its text (a flag given without the
/// value it may leave out is `true`); each person's email address trimmed, or addresses
/// split at commas, trimmed, and the empty ones left out, under the person's companion
/// column.
pub fn parse_dynamic_field_flags(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
) -> Result<ParsedFieldFlags, CliError> {
    let mut fields = BTreeMap::new();
    let Some(pg) = resource.pg_table else {
        return Ok(ParsedFieldFlags { fields });
    };
    for col in pg.columns() {
        let Some(given) = field_flag_name(col).and_then(|flag| parsed.given(&flag)) else {
            continue;
        };
        let raw_val = match given {
            Given::Text(value) => value.as_str(),
            _ => "true",
        };
        let col_type = col.column_type.unwrap_or(col.sql_type);
        fields.insert(col.name.to_string(), coerce_field_value(col_type, raw_val)?);
    }
    for person in person_fields(resource) {
        let Some(val) = parsed.text(&person.email_flag) else {
            continue;
        };
        let given = if person.is_list {
            Value::Array(
                val.split(',')
                    .map(ou_config::js::trim)
                    .filter(|email| !email.is_empty())
                    .map(|email| Value::String(email.to_string()))
                    .collect(),
            )
        } else {
            Value::String(ou_config::js::trim(val).to_string())
        };
        fields.insert(person.email_column_name.clone(), given);
    }
    Ok(ParsedFieldFlags { fields })
}

/// A create's or an update's field flags as commander's options write them, with what each
/// takes as `getValueName` in `CliCommands.ts` names it: `--title <text>`,
/// `--is-private [true|false]` (a value it may leave out), `--severity-id <id>`; and each
/// person's companion, `--user-email <email>` or `--owner-user-emails <emails>`.
pub fn field_flag_options(resource: &ResourceDescriptor) -> Vec<String> {
    let Some(pg) = resource.pg_table else {
        return Vec::new();
    };
    let joins: BTreeSet<&str> = pg
        .relations()
        .iter()
        .filter_map(|relation| relation.join_column)
        .collect();
    let columns = pg.columns().iter().filter_map(|column| {
        let flag = field_flag_name(column)?;
        let value_name = match column.column_type.unwrap_or(column.sql_type) {
            "Boolean" => "[true|false]",
            "Number"
            | "Positive Number"
            | "Small Positive Number"
            | "Big Positive Number"
            | "Small Number"
            | "Big Number" => "<number>",
            "Date" => "<date>",
            // An entity array's `<ids>` and an array's `<values>` are a many-to-many
            // relation's, which no flag here sets.
            "JSON" | "Monitor Steps" => "<json>",
            "Object ID" => "<id>",
            _ if joins.contains(column.name) => "<id>",
            "Color" => "<color>",
            "Email" => "<email>",
            "Short URL" | "URL" => "<url>",
            "Phone" => "<phone>",
            "Domain" => "<domain>",
            "Permission" => "<permission>",
            _ => "<text>",
        };
        Some(format!("{flag} {value_name}"))
    });
    let people = person_fields(resource).into_iter().map(|person| {
        let value_name = if person.is_list {
            "<emails>"
        } else {
            "<email>"
        };
        format!("{} {value_name}", person.email_flag)
    });
    columns.chain(people).collect()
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
    match (resource.pg_table, resource.ch_table) {
        (Some(pg), _) => pg.columns().iter().map(|c| c.name).collect(),
        (None, Some(ch)) => ch.columns().iter().map(|c| c.key).collect(),
        (None, None) => BTreeSet::new(),
    }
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
    use crate::commander::{read_command, CommandSpec, OptionSpec, Reading};
    use std::cell::RefCell;
    use std::future::{IntoFuture, Ready};
    use std::rc::Rc;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const UID: &str = "11111111-1111-4111-8111-111111111111";

    fn resource(name: &str) -> Result<ResourceDescriptor, String> {
        build_resource_catalog()
            .into_iter()
            .find(|r| r.name == name)
            .ok_or(format!("the catalog has no {name} resource"))
    }

    /// A resource described without any schema table.
    fn tableless() -> ResourceDescriptor {
        ResourceDescriptor {
            name: "widget".into(),
            singular_name: "Widget".into(),
            plural_name: "Widgets".into(),
            model_type: ResourceModelType::Database,
            api_path: "/widget".into(),
            operations: Vec::new(),
            actions: Vec::new(),
            pg_table: None,
            ch_table: None,
            action_spec: None,
        }
    }

    #[test]
    fn a_resource_without_schema_tables_has_no_fields() -> TestResult {
        let widget = tableless();
        assert_eq!(default_select_for(&widget), json!({}));
        assert!(describe_fields(&widget).is_empty());
        // As `generateSelectFromFields` reads a model it cannot find: with no columns at all.
        for field in ["_id", "name"] {
            let err = build_explicit_select(&widget, field)
                .err()
                .ok_or("a resource without columns has no fields")?;
            assert_eq!(
                err.message,
                format!(
                    "The widget resource has no field \"{field}\". `oneuptime widget fields` lists them."
                )
            );
        }
        Ok(())
    }

    #[test]
    fn analytics_explicit_select_names_only_the_chosen_columns() -> TestResult {
        let logs = resource("logs")?;
        for (fields, select) in [
            (
                "body, time",
                json!({ "_id": true, "body": true, "time": true }),
            ),
            ("_id", json!({ "_id": true })),
        ] {
            assert_eq!(build_explicit_select(&logs, fields)?, select, "{fields}");
        }
        // An analytics field is named whole: a dot is part of its name.
        for field in ["nope", "attributes.x"] {
            let err = build_explicit_select(&logs, field)
                .err()
                .ok_or("logs have no such field")?;
            assert_eq!(
                err.message,
                format!(
                    "The logs resource has no field \"{field}\". `oneuptime logs fields` lists them."
                )
            );
        }
        Ok(())
    }

    /// Selects `generateSelectFromFields` built for these `--fields` of an incident.
    #[test]
    fn explicit_selects_are_the_ones_node_builds() -> TestResult {
        let incident = resource("incident")?;
        let cases = [
            (
                "title, currentIncidentState, currentIncidentState.color.x, labels",
                json!({
                    "_id": true,
                    "title": true,
                    "currentIncidentState": { "_id": true, "name": true, "color": true },
                    "labels": { "_id": true, "name": true }
                }),
            ),
            ("_id,title.x", json!({ "_id": true, "title": true })),
            ("title,,title", json!({ "_id": true, "title": true })),
            (
                "monitors.name,monitors",
                json!({ "_id": true, "monitors": { "_id": true, "name": true } }),
            ),
            (
                "createdByUser.email,createdByUser",
                json!({ "_id": true, "createdByUser": { "_id": true, "email": true, "name": true } }),
            ),
        ];
        for (fields, select) in cases {
            assert_eq!(
                build_explicit_select(&incident, fields)?,
                select,
                "{fields}"
            );
        }
        for fields in ["", " , ", ",\u{a0},"] {
            let err = build_explicit_select(&incident, fields)
                .err()
                .ok_or("no field is named")?;
            assert_eq!(
                err.message,
                "--fields takes field names separated by commas. `oneuptime incident fields` lists them."
            );
        }
        Ok(())
    }

    #[test]
    fn explicit_select_reads_a_relation_with_its_id_and_name_column() -> TestResult {
        let cases = [
            (
                "incident",
                "currentIncidentState",
                json!({ "_id": true, "name": true }),
            ),
            (
                "incident-internal-note",
                "incident",
                json!({ "_id": true, "title": true }),
            ),
            (
                "status-page-subscriber",
                "statusPageResources",
                json!({ "_id": true, "displayName": true }),
            ),
            // A Domain has no name, title or display name column: its ID alone.
            ("dashboard-domain", "domain", json!({ "_id": true })),
            // A block is known by its value, the column SecurityBlock names its display name.
            (
                "security-block-enforcement",
                "securityBlock",
                json!({ "_id": true, "value": true }),
            ),
        ];
        for (name, relation, read) in cases {
            let mut expected = json!({ "_id": true });
            expected[relation] = read;
            assert_eq!(build_explicit_select(&resource(name)?, relation)?, expected);
        }
        Ok(())
    }

    #[test]
    fn explicit_select_merges_the_fields_dots_name_on_one_relation() -> TestResult {
        let fields = "currentIncidentState.color, currentIncidentState.order";
        assert_eq!(
            build_explicit_select(&resource("incident")?, fields)?,
            json!({
                "_id": true,
                "currentIncidentState": { "_id": true, "color": true, "order": true }
            })
        );
        Ok(())
    }

    #[test]
    fn explicit_select_reads_a_plain_column_whole_even_after_a_dot() -> TestResult {
        assert_eq!(
            build_explicit_select(&resource("incident")?, "title,title.foo,description.x")?,
            json!({ "_id": true, "title": true, "description": true })
        );
        Ok(())
    }

    #[test]
    fn explicit_select_refuses_an_unknown_relation() -> TestResult {
        let err = build_explicit_select(&resource("incident")?, "nope.name")
            .err()
            .ok_or("nope is no field of an incident")?;
        assert_eq!(
            err.message,
            "The incident resource has no field \"nope\". `oneuptime incident fields` lists them."
        );
        Ok(())
    }

    /// The queries `resolveRecordId` built for these IDs (trimmed), and the IDs it refused.
    #[test]
    fn friendly_ids_are_read_as_node_reads_them() {
        let columns = ActionSpecKind::Alert.friendly_id_columns();
        for (id, query) in [
            ("ALT-12", Some(json!({ "alertNumberWithPrefix": "ALT-12" }))),
            (
                "alt-012",
                Some(json!({ "alertNumberWithPrefix": "ALT-012" })),
            ),
            ("x9-1", Some(json!({ "alertNumberWithPrefix": "X9-1" }))),
            ("#12", Some(json!({ "alertNumber": 12 }))),
            ("0012", Some(json!({ "alertNumber": 12 }))),
            ("-18", None),
            ("9-1", None),
            ("A-", None),
            ("A-1-2", None),
            ("#", None),
            ("##1", None),
            ("#0", None),
            ("1.5", None),
            ("", None),
        ] {
            assert_eq!(friendly_id_query(columns, id), query, "{id}");
        }
        for (id, is_uuid) in [
            ("6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11", true),
            ("6F1C2A40-3B1E-4C55-9A0B-3E2F8D7C1A11", true),
            ("6f1c2a403b1e4c559a0b3e2f8d7c1a11", false),
            ("{6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11}", false),
            ("6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a1g", false),
            ("6f1c2a40-3b1e-4c55-9a0b3-e2f8d7c1a11", false),
        ] {
            assert_eq!(is_valid_uuid(id), is_uuid, "{id}");
        }
    }

    type AskedSelects = Rc<RefCell<Vec<Value>>>;

    /// A reader answering each request with the next scripted reply (then `null`), and
    /// recording the select it was asked for.
    fn scripted_reader(
        replies: Vec<Result<Value, CliError>>,
    ) -> (
        impl FnMut(Value) -> Ready<Result<Value, CliError>>,
        AskedSelects,
    ) {
        let asked = AskedSelects::default();
        let log = Rc::clone(&asked);
        let mut replies = replies.into_iter();
        let reader = move |select: Value| {
            log.borrow_mut().push(select);
            std::future::ready(replies.next().unwrap_or(Ok(Value::Null)))
        };
        (reader, asked)
    }

    fn refusal(column: &str) -> Result<Value, CliError> {
        Err(CliError::api(
            403,
            format!("You do not have permissions to select on - {column}. Ask an admin."),
        ))
    }

    #[tokio::test]
    async fn auto_strip_leaves_out_each_refused_column_and_reads_again() -> TestResult {
        let (reader, asked) =
            scripted_reader(vec![refusal("a"), refusal("b"), Ok(json!({ "data": [] }))]);
        let (value, stripped) =
            read_with_auto_strip(json!({ "_id": true, "a": true, "b": true }), false, reader)
                .await?;
        assert_eq!(value, json!({ "data": [] }));
        assert_eq!(stripped, vec!["a", "b"]);
        assert_eq!(
            *asked.borrow(),
            vec![
                json!({ "_id": true, "a": true, "b": true }),
                json!({ "_id": true, "b": true }),
                json!({ "_id": true }),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn auto_strip_gives_back_errors_that_refuse_no_selected_column() -> TestResult {
        for reply in [refusal("other"), Err(CliError::api(500, "Server error"))] {
            let expected = reply.clone().err();
            let (reader, asked) = scripted_reader(vec![reply]);
            let err = read_with_auto_strip(json!({ "_id": true }), false, reader)
                .await
                .err();
            assert_eq!(err, expected);
            assert_eq!(asked.borrow().len(), 1);
        }
        Ok(())
    }

    #[tokio::test]
    async fn auto_strip_never_leaves_out_fields_chosen_with_fields() -> TestResult {
        let (reader, asked) = scripted_reader(vec![refusal("a")]);
        let err = read_with_auto_strip(json!({ "a": true }), true, reader)
            .await
            .err()
            .ok_or("a chosen field is not left out")?;
        assert_eq!(err.status_code, Some(403));
        assert_eq!(asked.borrow().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn auto_strip_gives_up_after_twenty_five_refused_columns() -> TestResult {
        let columns: Vec<String> = (0..26).map(|i| format!("c{i}")).collect();
        let select = Value::Object(
            columns
                .iter()
                .map(|c| (c.clone(), Value::Bool(true)))
                .collect(),
        );
        let (reader, asked) = scripted_reader(columns.iter().map(|c| refusal(c)).collect());
        let err = read_with_auto_strip(select, false, reader)
            .await
            .err()
            .ok_or("twenty-five refusals are too many")?;
        assert_eq!(
            err.message,
            "Exceeded maximum retries stripping restricted select columns."
        );
        assert_eq!(asked.borrow().len(), 25);
        Ok(())
    }

    #[test]
    fn a_refusal_without_a_column_name_names_nothing() {
        assert_eq!(
            extract_disallowed_select_column("You do not have permissions to select on - ."),
            None
        );
        assert_eq!(extract_disallowed_select_column("Something else"), None);
    }

    #[test]
    fn numbers_that_do_not_parse_are_refused() -> TestResult {
        let err = coerce_field_value("Number", "twelve")
            .err()
            .ok_or("twelve is no number")?;
        assert_eq!(err.message, "Invalid numeric value \"twelve\".");
        assert_eq!(coerce_field_value("Port", " 8080 ")?, json!(8080));
        Ok(())
    }

    #[test]
    fn entity_arrays_refuse_bad_json_and_ids_that_are_not_uuids() -> TestResult {
        let err = coerce_field_value("EntityArray", "[not json")
            .err()
            .ok_or("not JSON")?;
        assert!(
            err.message.starts_with("Invalid JSON array: "),
            "{}",
            err.message
        );
        let err = coerce_field_value("EntityArray", &format!("abc, {UID}"))
            .err()
            .ok_or("abc is no UUID")?;
        assert_eq!(err.message, "Invalid UUID \"abc\".");
        Ok(())
    }

    #[test]
    fn json_fields_refuse_text_that_is_not_json() -> TestResult {
        let err = coerce_field_value("JSON", "{oops")
            .err()
            .ok_or("not JSON")?;
        assert!(err.message.starts_with("Invalid JSON: "), "{}", err.message);
        Ok(())
    }

    #[test]
    fn permissions_are_unquoted_only_when_they_are_json_strings() -> TestResult {
        assert_eq!(
            coerce_field_value("Permission", " ProjectOwner ")?,
            json!("ProjectOwner")
        );
        assert_eq!(
            coerce_field_value("Permission", "\"bad\\q\"")?,
            json!("\"bad\\q\"")
        );
        Ok(())
    }

    #[test]
    fn custom_role_delete_refuses_a_replacement_that_is_not_a_uuid() -> TestResult {
        let err = build_custom_role_delete_choices(UID, Some("CustomRole"), Some("role-7"))
            .err()
            .ok_or("role-7 is no UUID")?;
        assert_eq!(err.message, "Invalid replacement role UUID \"role-7\".");
        Ok(())
    }

    #[test]
    fn custom_role_delete_refuses_an_unknown_workflow_mode() -> TestResult {
        let err = build_custom_role_delete_choices(UID, Some("Admin"), None)
            .err()
            .ok_or("Admin is no mode")?;
        assert_eq!(
            err.message,
            "Invalid --workflows-run-as value \"Admin\". Use Default or CustomRole."
        );
        Ok(())
    }

    type Bodies = Arc<Mutex<Vec<Value>>>;
    type Server = tokio::task::JoinHandle<std::io::Result<()>>;

    /// Answers every `POST /api/team-member/get-list` with `reply`, recording the request bodies.
    async fn team_member_server(
        reply: Value,
    ) -> Result<(ApiClient, Bodies, Server), Box<dyn std::error::Error>> {
        let bodies = Bodies::default();
        let seen = Arc::clone(&bodies);
        let app = axum::Router::new().route(
            "/api/team-member/get-list",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let seen = Arc::clone(&seen);
                let reply = reply.clone();
                async move {
                    seen.lock().await.push(body);
                    axum::Json(reply)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let client = ApiClient::new(format!("http://{}", listener.local_addr()?), "key")?;
        Ok((
            client,
            bodies,
            tokio::spawn(axum::serve(listener, app).into_future()),
        ))
    }

    #[tokio::test]
    async fn person_lookup_asks_the_server_for_that_address_oldest_first() -> TestResult {
        let (client, bodies, server) = team_member_server(json!({ "data": [
            { "_id": "tm1", "userId": "u-1", "user": { "_id": "u-1", "email": "ada@example.com" } }
        ] }))
        .await?;
        assert_eq!(
            find_person_id_by_email(&client, "  Ada@Example.com ").await?,
            Some("u-1".to_string())
        );
        assert_eq!(
            *bodies.lock().await,
            vec![json!({
                "query": { "user": { "email": "ada@example.com" } },
                "select": { "_id": true, "userId": true, "user": { "_id": true, "email": true } },
                "skip": 0,
                "limit": 100,
                "sort": { "createdAt": "ASC" }
            })]
        );
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn person_lookup_reads_wrapped_addresses_and_ids() -> TestResult {
        let (client, _, server) = team_member_server(json!([
            { "_id": "tm0", "user": { "_id": "u-0", "email": "someone@example.com" } },
            // Ada's first membership names no user ID, so the next one answers.
            { "_id": "tm1", "user": { "email": { "_type": "Email", "value": "ada@example.com" } } },
            {
                "_id": "tm2",
                "userId": { "_id": "u-2" },
                "user": { "email": { "_type": "Email", "value": "ADA@example.com" } }
            }
        ]))
        .await?;
        assert_eq!(
            find_person_id_by_email(&client, "ada@example.com").await?,
            Some("u-2".to_string())
        );
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn person_lookup_without_rows_finds_nobody() -> TestResult {
        let (client, _, server) = team_member_server(json!({ "count": 0 })).await?;
        assert_eq!(
            find_person_id_by_email(&client, "ada@example.com").await?,
            None
        );
        server.abort();
        Ok(())
    }

    /// What a create's field flags give, read as commander reads them; or its refusal.
    fn read_field_flags(
        resource: &ResourceDescriptor,
        words: &[&str],
    ) -> Result<ParsedFieldFlags, Box<dyn std::error::Error>> {
        let spec = field_flag_options(resource).iter().fold(
            CommandSpec::new(&[], &["--data <json>", "--file <path>"]),
            |spec, flags| spec.with(OptionSpec::new(flags)),
        );
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        match read_command(&[], &words, &spec, &[]) {
            Reading::Runs(parsed) => Ok(parse_dynamic_field_flags(resource, &parsed)?),
            refused => Err(format!("{refused:?}").into()),
        }
    }

    /// `fixtures/node_field_flag_options.json`: field flags of the Node CLI's create
    /// commands as commander's options write them (`addFieldFlags`), with what each takes,
    /// a few of each kind, as `[table, flags]`. The ones a many-to-many relation gives
    /// (`--labels <ids>`) are left out: this CLI has none.
    const NODE_FIELD_FLAG_OPTIONS_JSON: &str =
        include_str!("../fixtures/node_field_flag_options.json");

    #[test]
    fn field_flags_take_what_node_names_their_values() -> TestResult {
        let catalog = build_resource_catalog();
        let rows: Vec<(String, String)> = serde_json::from_str(NODE_FIELD_FLAG_OPTIONS_JSON)?;
        let given: Vec<(String, String)> = rows
            .iter()
            .filter(|(table, flags)| {
                catalog
                    .iter()
                    .find(|resource| resource.pg_table.map(|pg| pg.table_name) == Some(table))
                    .map(field_flag_options)
                    .unwrap_or_default()
                    .contains(flags)
            })
            .cloned()
            .collect();
        assert_eq!(given, rows);
        // Every column a flag sets is named as Node names its value.
        let named: BTreeSet<String> = catalog
            .iter()
            .flat_map(field_flag_options)
            .filter_map(|flags| Some(flags.split_once(' ')?.1.to_string()))
            .collect();
        assert_eq!(
            named,
            BTreeSet::from_iter(
                [
                    "<color>",
                    "<date>",
                    "<domain>",
                    "<email>",
                    "<emails>",
                    "<id>",
                    "<json>",
                    "<number>",
                    "<permission>",
                    "<phone>",
                    "<text>",
                    "<url>",
                    "[true|false]",
                ]
                .map(String::from)
            )
        );
        Ok(())
    }

    #[test]
    fn analytics_resources_take_no_field_flags() -> TestResult {
        let logs = resource("logs")?;
        assert!(field_flag_options(&logs).is_empty());
        assert!(person_fields(&logs).is_empty());
        assert!(read_field_flags(&logs, &[])?.fields.is_empty());
        let err = read_field_flags(&logs, &["--body", "x"])
            .err()
            .ok_or("logs take no field flags")?;
        assert_eq!(
            err.to_string(),
            "Refused(\"error: unknown option '--body'\")"
        );
        Ok(())
    }

    #[test]
    fn email_flags_take_their_value_inline_or_next() -> TestResult {
        let team_member = resource("team-member")?;
        for argv in [
            vec!["--user-email=ada@example.com"],
            vec!["--user-email", " ada@example.com\u{feff}"],
        ] {
            let parsed = read_field_flags(&team_member, &argv)?;
            assert_eq!(
                parsed.fields.get("userEmail"),
                Some(&json!("ada@example.com"))
            );
        }
        // A list's addresses are split at commas, trimmed, and the empty ones left out.
        let rule = resource("incident-owner-rule")?;
        let parsed = read_field_flags(&rule, &["--owner-user-emails", " a@x.com, ,B@x.com,"])?;
        assert_eq!(
            parsed.fields.get("ownerUserEmails"),
            Some(&json!(["a@x.com", "B@x.com"]))
        );
        let err = read_field_flags(&team_member, &["--user-email"])
            .err()
            .ok_or("the address is missing")?;
        assert_eq!(
            err.to_string(),
            "Refused(\"error: option '--user-email <email>' argument missing\")"
        );
        // Only a column that names a person has a companion: an incident has none.
        let err = read_field_flags(&resource("incident")?, &["--user-email=a@x.com"])
            .err()
            .ok_or("an incident names no one by email")?;
        assert_eq!(
            err.to_string(),
            "Refused(\"error: unknown option '--user-email=a@x.com'\")"
        );
        Ok(())
    }

    /// `fixtures/node_person_flags.json` holds, for every person flag the Node CLI's
    /// `getCliFieldFlags` gives a resource (over `getCliResources`), its table, column, flag,
    /// companion column and flag, whether it names a set of people, and whether it invites.
    const NODE_PERSON_FLAGS_JSON: &str = include_str!("../fixtures/node_person_flags.json");

    type PersonRow = (String, String, String, String, String, bool, bool);

    #[test]
    fn person_fields_are_the_ones_node_gives() -> TestResult {
        let rows: Vec<PersonRow> = serde_json::from_str(NODE_PERSON_FLAGS_JSON)?;
        let mut node: BTreeMap<String, Vec<PersonRow>> = BTreeMap::new();
        for row in rows {
            node.entry(row.0.clone()).or_default().push(row);
        }
        let mut rust: BTreeMap<String, Vec<PersonRow>> = BTreeMap::new();
        for resource in build_resource_catalog() {
            let Some(pg) = resource.pg_table else {
                continue;
            };
            for person in person_fields(&resource) {
                rust.entry(pg.table_name.to_string()).or_default().push((
                    pg.table_name.to_string(),
                    person.column_name.to_string(),
                    person.flag,
                    person.email_column_name,
                    person.email_flag,
                    person.is_list,
                    person.invites_by_email,
                ));
            }
        }
        // Node gives a data security issue no field flags at all, as the API cannot create
        // one (`getTerraformAttributes`); the Rust CLI flags what a create or an update may
        // write, so it names the person assigned to one by email too.
        let extra = rust.remove("DataSecurityIssue").unwrap_or_default();
        assert_eq!(
            extra.iter().map(|row| row.1.as_str()).collect::<Vec<_>>(),
            ["assignedToUserId"]
        );
        assert_eq!(rust, node);
        Ok(())
    }

    #[test]
    fn person_email_columns_are_named_as_node_names_them() {
        for (column, is_list, companion) in [
            ("userId", false, "userEmail"),
            ("overrideUserId", false, "overrideUserEmail"),
            ("Id", false, "IdEmail"),
            ("owner", false, "ownerEmail"),
            ("ownerUsers", true, "ownerUserEmails"),
            ("Users", true, "UsersEmails"),
            ("watchers", true, "watchersEmails"),
        ] {
            assert_eq!(
                person_email_column_name(column, is_list),
                companion,
                "{column}"
            );
        }
    }

    #[test]
    fn boolean_flags_take_an_explicit_value_or_mean_true() -> TestResult {
        let words = [
            "--is-private",
            "false",
            "--enable-reminders",
            "--title",
            "T",
            "--pause-monitoring",
        ];
        let parsed = read_field_flags(&resource("incident")?, &words)?;
        assert_eq!(parsed.fields.get("isPrivate"), Some(&json!(false)));
        assert_eq!(parsed.fields.get("enableReminders"), Some(&json!(true)));
        assert_eq!(parsed.fields.get("title"), Some(&json!("T")));
        assert_eq!(parsed.fields.get("pauseMonitoring"), Some(&json!(true)));
        Ok(())
    }

    /// Each field of a resource with the flag that sets it, if any.
    fn field_flags(name: &str) -> Result<BTreeMap<String, Option<String>>, String> {
        Ok(describe_fields(&resource(name)?)
            .into_iter()
            .map(|f| (f.name, f.flag))
            .collect())
    }

    #[test]
    fn columns_whose_flag_the_cli_reserves_are_set_only_with_data() -> TestResult {
        assert_eq!(field_flags("data-source")?.get("url"), Some(&None));
        assert_eq!(field_flags("llm-provider")?.get("apiKey"), Some(&None));
        assert_eq!(
            field_flags("incoming-call-policy")?.get("noAnswerMessage"),
            Some(&None)
        );
        assert_eq!(
            field_flags("incident")?.get("title"),
            Some(&Some("--title".to_string()))
        );
        Ok(())
    }

    #[test]
    fn command_names_fall_back_to_the_singular_name_for_nested_paths() {
        assert_eq!(
            command_name_from_api_path("/status-page/domain", "Status Page Domain"),
            "status-page-domain"
        );
        assert_eq!(command_name_from_api_path("/", "Monitor"), "monitor");
        assert_eq!(
            command_name_from_api_path("/Incident/", "Incident"),
            "incident"
        );
    }

    #[test]
    fn kebab_case_collapses_runs_of_separators() {
        assert_eq!(to_kebab_case("Status  Page"), "status-page");
        assert_eq!(to_kebab_case("-leading"), "leading");
        assert_eq!(to_kebab_case("SLO History"), "slo-history");
    }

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
            assert!(!spec.friendly_id_columns().example.is_empty());
            assert!(!spec.parent_id_field().is_empty());
            assert!(!spec.state_id_field().0.is_empty());
            assert!(!spec.related_api_paths().0.is_empty());
        }

        // Dynamic field flags parsing (inline =, boolean bare flag, email companion, errors)
        let catalog = build_resource_catalog();
        let inc = find_resource(&catalog, "incident").ok_or("missing incident")?;
        let parsed = read_field_flags(inc, &["--title=Test"])?;
        assert_eq!(parsed.fields.get("title"), Some(&json!("Test")));
        // An operand is no field: commander lets it by.
        assert!(read_field_flags(inc, &["positional"])?.fields.is_empty());
        assert!(read_field_flags(inc, &["--no-such-flag", "x"]).is_err());
        assert!(read_field_flags(inc, &["--title"]).is_err());
        let analytics = catalog
            .iter()
            .find(|r| r.model_type == ResourceModelType::Analytics)
            .ok_or("missing analytics")?;
        assert!(read_field_flags(analytics, &["--x", "1"]).is_err());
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
