//! CLI field value parsing, coercion, friendly-ID lookup, person resolution,
//! and dynamic field flag generation.

use super::{
    cli_resource_name, one_line, split_capital_runs_before_words, to_cli_flag, ActionSpecKind,
    ResourceDescriptor, AUTO_GENERATED_COLUMNS, CLI_RESERVED_FLAGS, ON_CALL_RULE_COLUMNS,
    RULE_CRITERIA_COLUMN, RULE_EMPTIED_LIMITS_COLUMN, SERVER_SET_COLUMNS,
};
use crate::client::ApiClient;
use crate::commander::{Given, OptionSpec, Parsed};
use crate::error::CliError;
use ou_schema_ir::{
    is_after_create_column_kept_from_updates, PgColumnDescriptor, PgRelationDescriptor,
    PgTableDescriptor,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub fn is_js_whitespace(ch: char) -> bool {
    ou_config::js::is_whitespace(ch)
}

/// Parses a comma-separated list or JSON array of strings (`parseCliList` in `CliCommands.ts`).
pub fn parse_cli_list(flag: &str, raw: &str) -> Result<Vec<String>, CliError> {
    let text = ou_config::js::trim(raw);
    if text.starts_with('[') {
        let parsed: Value = serde_json::from_str(text).map_err(|_| {
            let quoted = serde_json::to_string(raw).unwrap_or_else(|_| format!("\"{raw}\""));
            CliError::new(format!(
                "{flag} takes values separated by commas, or a JSON array, and {quoted} is neither."
            ))
        })?;
        let Some(items) = parsed.as_array() else {
            return Err(CliError::new(format!(
                "{flag} takes a JSON array of strings, such as [\"a\",\"b\"]."
            )));
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let Some(s) = item.as_str() else {
                return Err(CliError::new(format!(
                    "{flag} takes a JSON array of strings, such as [\"a\",\"b\"]."
                )));
            };
            out.push(s.to_string());
        }
        return Ok(out);
    }

    Ok(text
        .split(',')
        .map(ou_config::js::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect())
}

fn assert_cli_ids(
    flag: &str,
    is_list: bool,
    related_resource: Option<&str>,
    ids: &[String],
) -> Result<(), CliError> {
    for id in ids {
        if !is_valid_uuid(id) {
            let quoted = serde_json::to_string(id).unwrap_or_else(|_| format!("\"{id}\""));
            let noun = if is_list { "IDs" } else { "an ID" };
            let hint = related_resource
                .map(|r| format!(" Find them with `oneuptime {r} list`."))
                .unwrap_or_default();
            return Err(CliError::new(format!(
                "{flag} takes {noun}, such as 6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11, and {quoted} is not one.{hint}"
            )));
        }
    }
    Ok(())
}

/// `new Date(raw.trim()).toISOString()`, or `None` for an empty or invalid date.
fn parse_js_iso_date(raw: &str) -> Option<String> {
    crate::js_date::parse(ou_config::js::trim(raw))
        .map(|instant| crate::js_date::to_iso_string(&instant))
}

/// Parses a CLI field flag value using Node's exact `parseCliFieldValue` rules and error messages.
pub fn parse_cli_field_value(
    desc: &CliFieldFlagDescriptor,
    given: &Given,
) -> Result<Value, CliError> {
    let raw = match given {
        Given::Text(s) => s.as_str(),
        Given::Flag => {
            if desc.kind == FieldFlagKind::Bool {
                return Ok(Value::Bool(true));
            }
            return Err(CliError::new(format!(
                "{} needs a value: {}.",
                desc.flag, desc.value_name
            )));
        }
        Given::Texts(items) => items.last().map(String::as_str).unwrap_or(""),
    };

    let quoted = || serde_json::to_string(raw).unwrap_or_else(|_| format!("\"{raw}\""));

    match desc.kind {
        FieldFlagKind::Bool => match ou_config::js::trim(raw).to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" | "on" => Ok(Value::Bool(true)),
            "false" | "no" | "0" | "off" => Ok(Value::Bool(false)),
            _ => Err(CliError::new(format!(
                "{} takes true or false, and {} is neither.",
                desc.flag,
                quoted()
            ))),
        },
        FieldFlagKind::Number => {
            let trimmed = ou_config::js::trim(raw);
            let n: f64 = trimmed
                .parse()
                .ok()
                .filter(|n: &f64| n.is_finite())
                .ok_or_else(|| {
                    CliError::new(format!(
                        "{} takes a number, and {} is not one.",
                        desc.flag,
                        quoted()
                    ))
                })?;
            if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
                Ok(Value::Number((n as i64).into()))
            } else {
                Ok(Value::from(n))
            }
        }
        FieldFlagKind::DateTime => parse_js_iso_date(raw).map(Value::String).ok_or_else(|| {
            CliError::new(format!(
                "{} takes a date and time, such as 2026-11-01T10:00:00Z, and {} is not one.",
                desc.flag,
                quoted()
            ))
        }),
        FieldFlagKind::IdSet => {
            let ids = parse_cli_list(&desc.flag, raw)?;
            assert_cli_ids(&desc.flag, true, desc.related_resource.as_deref(), &ids)?;
            Ok(Value::Array(
                ids.into_iter().map(|id| json!({ "_id": id })).collect(),
            ))
        }
        FieldFlagKind::StringSet => {
            let items = parse_cli_list(&desc.flag, raw)?;
            Ok(Value::Array(items.into_iter().map(Value::String).collect()))
        }
        FieldFlagKind::Json | FieldFlagKind::MonitorSteps => {
            serde_json::from_str(raw).map_err(|_| {
                CliError::new(format!(
                    "{} takes JSON, and {} is not JSON. In Bash and zsh, wrap it in single quotes.",
                    desc.flag,
                    quoted()
                ))
            })
        }
        FieldFlagKind::String => {
            if desc.value_name == "<id>" && matches!(desc.column_type, "Object ID" | "ObjectID") {
                let trimmed = ou_config::js::trim(raw);
                assert_cli_ids(
                    &desc.flag,
                    false,
                    desc.related_resource.as_deref(),
                    &[trimmed.to_string()],
                )?;
                return Ok(Value::String(trimmed.to_string()));
            }
            if desc.column_type == "Permission" {
                let trimmed = ou_config::js::trim(raw);
                if trimmed.starts_with('"') {
                    if let Ok(unquoted) = serde_json::from_str::<String>(trimmed) {
                        return Ok(Value::String(unquoted));
                    }
                }
                return Ok(Value::String(raw.to_string()));
            }
            Ok(Value::String(raw.to_string()))
        }
    }
}

/// Coerces a CLI string value for a column type (`Boolean`, `Number`, `Date`, `Entity Array`,
/// `Array`, `JSON`, `Object ID`, etc.) using Node's `parseCliFieldValue` semantics.
pub fn coerce_field_value(col_type: &str, raw: &str) -> Result<Value, CliError> {
    let kind = match col_type {
        "Boolean" => FieldFlagKind::Bool,
        "Number"
        | "Positive Number"
        | "Small Positive Number"
        | "Big Positive Number"
        | "Small Number"
        | "Big Number"
        | "PositiveNumber"
        | "SmallPositiveNumber"
        | "BigPositiveNumber"
        | "SmallNumber"
        | "BigNumber" => FieldFlagKind::Number,
        "Date" => FieldFlagKind::DateTime,
        "Entity Array" | "EntityArray" => FieldFlagKind::IdSet,
        "Array" => FieldFlagKind::StringSet,
        "JSON" => FieldFlagKind::Json,
        "Monitor Steps" | "MonitorSteps" => FieldFlagKind::MonitorSteps,
        _ => FieldFlagKind::String,
    };
    let value_name = match kind {
        FieldFlagKind::Bool => "[true|false]",
        FieldFlagKind::Number => "<number>",
        FieldFlagKind::DateTime => "<date>",
        FieldFlagKind::IdSet => "<ids>",
        FieldFlagKind::StringSet => "<values>",
        FieldFlagKind::Json | FieldFlagKind::MonitorSteps => "<json>",
        FieldFlagKind::String => match col_type {
            "Object ID" | "ObjectID" | "Entity" => "<id>",
            "Permission" => "<permission>",
            _ => "<text>",
        },
    };
    let normalized_type = match col_type {
        "ObjectID" | "Entity" => "Object ID",
        _ => col_type,
    };
    let desc = CliFieldFlagDescriptor {
        column_name: "value",
        flag: "--value".to_string(),
        value_name,
        kind,
        column_type: match normalized_type {
            "Object ID" => "Object ID",
            "Permission" => "Permission",
            _ => "",
        },
        is_required: false,
        in_create: true,
        in_update: true,
        description: String::new(),
        related_resource: None,
        is_secret: false,
        person: None,
    };
    let given = if kind == FieldFlagKind::Bool && ou_config::js::trim(raw).is_empty() {
        Given::Flag
    } else {
        Given::Text(raw.to_string())
    };
    parse_cli_field_value(&desc, &given)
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

/// Write operation for separating create vs update field flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldFlagOperation {
    /// `oneuptime <resource> create`
    Create,
    /// `oneuptime <resource> update <id>`
    Update,
}

/// Value kind matching Node's `TerraformValueKind` (`TerraformSchema.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldFlagKind {
    String,
    Number,
    Bool,
    DateTime,
    IdSet,
    StringSet,
    Json,
    MonitorSteps,
}

/// Full metadata for one CLI field flag (`CliFieldFlag` in `CliCommands.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliFieldFlagDescriptor {
    pub column_name: &'static str,
    pub flag: String,
    pub value_name: &'static str,
    pub kind: FieldFlagKind,
    pub column_type: &'static str,
    /// A create must give it (or the person's email address instead).
    pub is_required: bool,
    pub in_create: bool,
    pub in_update: bool,
    /// What the field is for, on one line: the model's words, or its title.
    pub description: String,
    pub related_resource: Option<String>,
    /// Hashed or encrypted: OneUptime never shows it again.
    pub is_secret: bool,
    pub person: Option<PersonField>,
}

/// The base model's columns that say what created a record and what last changed it
/// (`RECORD_ACTOR_COLUMNS`): read by whoever may read who created it, written by no request.
const RECORD_ACTOR_FIELDS: &[&str] = &[
    "createdByActorType",
    "createdByActorId",
    "lastModifiedAt",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
    "lastModifiedByUserId",
    "lastModifiedByUser",
];

/// The timestamps, read as the record is (`TIMESTAMP_ACCESS_CONTROL_COLUMNS`).
const TIMESTAMP_FIELDS: &[&str] = &["createdAt", "deletedAt", "updatedAt"];

/// The columns every select may name, whatever the caller holds (`ALWAYS_SELECTABLE_COLUMNS`
/// in `Common/Types/HeldPermissions.ts`): a field without a read rule is readable when it is
/// one of them.
pub(super) const SELECTABLE_WITHOUT_READ_RULE: &[&str] =
    &["_id", "createdAt", "updatedAt", "deletedAt", "version"];

/// `OnCallRuleBaseModel`'s relation to the holiday calendar, read and written as the rule is.
const ON_CALL_RULE_HOLIDAY_CALENDAR: &str = "workingHoursHolidayCalendar";

/// A column or a relation of a model: what `getTableColumns` lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelField {
    Column(&'static PgColumnDescriptor),
    Relation(&'static PgRelationDescriptor),
}

impl ModelField {
    /// The property: `incidentSeverityId`, `labels`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Column(col) => col.name,
            Self::Relation(rel) => rel.property_name,
        }
    }

    /// Its `TableColumnType`: a relation to one record is an Entity, to several an Entity Array.
    pub fn column_type(self) -> &'static str {
        match self {
            Self::Column(col) => col.column_type.unwrap_or(col.sql_type),
            Self::Relation(rel) if rel.relation_type == "many-to-many" => "Entity Array",
            Self::Relation(_) => "Entity",
        }
    }

    /// What the model calls it, or its name (`column.title || name`).
    pub fn title(self) -> &'static str {
        match self {
            Self::Column(col) => col.title.filter(|t| !t.is_empty()).unwrap_or(col.name),
            Self::Relation(rel) => rel
                .title
                .filter(|t| !t.is_empty())
                .unwrap_or(rel.property_name),
        }
    }

    /// What the model says it is for.
    pub fn description(self) -> Option<&'static str> {
        match self {
            Self::Column(col) => col.description,
            Self::Relation(rel) => rel.description,
        }
    }

    /// Whether the model marks it a secret, which a list prints only when `--fields` names it.
    pub(super) fn is_marked_secret(self) -> bool {
        matches!(self, Self::Column(col) if col.secret)
    }
}

/// Every column and relation of a model, in the order it declares them, the base model's
/// first (`getTableColumns`).
pub fn model_fields(pg: &PgTableDescriptor) -> Vec<ModelField> {
    pg.field_order()
        .iter()
        .filter_map(|name| {
            pg.find_column(name).map(ModelField::Column).or_else(|| {
                pg.relations()
                    .iter()
                    .find(|rel| rel.property_name == *name)
                    .map(ModelField::Relation)
            })
        })
        .collect()
}

/// Who may set a field on create, read it, and set it on update.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct FieldAccess {
    create: Vec<&'static str>,
    pub(super) read: Vec<&'static str>,
    update: Vec<&'static str>,
}

fn table_access(pg: &PgTableDescriptor) -> FieldAccess {
    FieldAccess {
        create: pg.create_permissions().to_vec(),
        read: pg.read_permissions().to_vec(),
        update: pg.update_permissions().to_vec(),
    }
}

fn is_rule_model(table: &PgTableDescriptor) -> bool {
    table.find_column(RULE_CRITERIA_COLUMN).is_some()
        && table.find_column(RULE_EMPTIED_LIMITS_COLUMN).is_some()
}

fn is_on_call_rule_model(table: &PgTableDescriptor) -> bool {
    ON_CALL_RULE_COLUMNS
        .iter()
        .all(|name| table.find_column(name).is_some())
}

/// A field's access rule, as the model merges them (`getColumnAccessControlForAllColumns`):
/// the ID and the timestamps as the record, what created and last changed it as who created
/// it, a rule's own fields as the rule, and any other field as it declares; `None` for a field
/// that declares none.
pub(super) fn field_access(pg: &PgTableDescriptor, field: ModelField) -> Option<FieldAccess> {
    let name = field.name();
    // RuleBaseModel's and OnCallRuleBaseModel's, over the base model's.
    if is_rule_model(pg) {
        if name == RULE_CRITERIA_COLUMN {
            return Some(table_access(pg));
        }
        if name == RULE_EMPTIED_LIMITS_COLUMN {
            return Some(FieldAccess {
                read: pg.read_permissions().to_vec(),
                ..FieldAccess::default()
            });
        }
    }
    if is_on_call_rule_model(pg)
        && (ON_CALL_RULE_COLUMNS.contains(&name) || name == ON_CALL_RULE_HOLIDAY_CALENDAR)
    {
        return Some(table_access(pg));
    }
    if RECORD_ACTOR_FIELDS.contains(&name) {
        let readers = pg
            .find_column("createdByUserId")
            .and_then(|col| col.declared_read_permissions())
            .unwrap_or(pg.read_permissions());
        return Some(FieldAccess {
            read: readers.iter().copied().filter(|p| *p != "Public").collect(),
            ..FieldAccess::default()
        });
    }
    if name == "_id" {
        return Some(table_access(pg));
    }
    if TIMESTAMP_FIELDS.contains(&name) {
        let table = table_access(pg);
        // A session awaiting SSO reads no timestamps; API keys keep what they read.
        let mut read: Vec<&'static str> = Vec::with_capacity(table.read.len());
        for permission in &table.read {
            let permission = if *permission == "UnAuthorizedSsoUser" {
                "ProjectApiKey"
            } else {
                permission
            };
            if !read.contains(&permission) {
                read.push(permission);
            }
        }
        return Some(FieldAccess { read, ..table });
    }
    match field {
        ModelField::Column(col) => col.has_declared_access_control().then(|| FieldAccess {
            create: col.create_permissions().to_vec(),
            read: col.read_permissions().to_vec(),
            update: col.update_permissions().to_vec(),
        }),
        ModelField::Relation(rel) => rel.has_declared_access_control().then(|| FieldAccess {
            create: rel.create_permissions().to_vec(),
            read: rel.read_permissions().to_vec(),
            update: rel.update_permissions().to_vec(),
        }),
    }
}

/// Whether a key may read the field back (`isReadableColumn` in `SelectFieldGenerator.ts`):
/// its read rule names someone other than a signed-in user alone; without one, it is a
/// column every select may name.
pub(super) fn is_readable_field(pg: &PgTableDescriptor, field: ModelField) -> bool {
    match field_access(pg, field) {
        Some(access) => !access.read.is_empty() && access.read != ["CurrentUser"],
        None => SELECTABLE_WITHOUT_READ_RULE.contains(&field.name()),
    }
}

/// Whether the API's create (or update) schema has the field (`isColumnInWriteSchema` in
/// `TerraformSchema.ts`): not one the reference leaves out, a relation to one record, or
/// what only OneUptime writes; one without an access rule always, one with a rule when it
/// lets someone write it. An update's has no column OneUptime keeps once the record exists
/// that its record's update hooks do not move the record for yet, which the server refuses
/// on an update (`ou_schema_ir::AFTER_CREATE_COLUMNS_AN_UPDATE_SETS`).
fn is_in_write_schema(pg: &PgTableDescriptor, field: ModelField, op: FieldFlagOperation) -> bool {
    match field {
        ModelField::Column(col) => {
            if col.hide_column_in_documentation
                || col.computed
                || col.server_owned == Some("always")
                || (op == FieldFlagOperation::Update
                    && is_after_create_column_kept_from_updates(pg.table_name, col))
            {
                return false;
            }
        }
        ModelField::Relation(rel) => {
            if rel.relation_type != "many-to-many" || rel.server_owned == Some("always") {
                return false;
            }
        }
    }
    let name = field.name();
    if name == "_id" || AUTO_GENERATED_COLUMNS.contains(&name) {
        return false;
    }
    match field_access(pg, field) {
        None => true,
        Some(access) => match op {
            FieldFlagOperation::Create => !access.create.is_empty(),
            FieldFlagOperation::Update => !access.update.is_empty(),
        },
    }
}

/// A field a create or an update of a model's records may set (`TerraformAttributeDescriptor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteAttribute {
    pub field: ModelField,
    /// What the command line writes it as; `None` for what it cannot write (a file's bytes).
    pub kind: Option<FieldFlagKind>,
    pub in_create: bool,
    pub in_update: bool,
    /// A create must give it.
    pub is_required: bool,
    /// Hashed or encrypted, or named as a credential: OneUptime never shows it again.
    pub is_secret: bool,
    /// The table of the records an ID or a list of IDs names.
    pub related_table: Option<&'static str>,
}

/// The fields a create or an update of a model's records may set, in the order the model
/// declares them (`getTerraformAttributes` in `TerraformSchema.ts`): none when the public API
/// cannot create its records.
pub fn write_attributes(pg: &PgTableDescriptor) -> Vec<WriteAttribute> {
    if !pg.enable_documentation
        || pg.crud_api_path.is_none()
        || is_api_excluded_for_permissions(pg.create_permissions())
    {
        return Vec::new();
    }
    let can_update = !is_api_excluded_for_permissions(pg.update_permissions());
    // The ID columns whose relation names them (`getRelatedModelsByForeignKey`).
    let foreign_keys: HashMap<&str, &str> = pg
        .relations()
        .iter()
        .filter(|rel| rel.relation_type == "many-to-one")
        .filter_map(|rel| Some((rel.many_to_one_relation_column?, rel.target_table)))
        .collect();
    model_fields(pg)
        .into_iter()
        .filter_map(|field| {
            let in_create = is_in_write_schema(pg, field, FieldFlagOperation::Create);
            let in_update = can_update && is_in_write_schema(pg, field, FieldFlagOperation::Update);
            if (!in_create && !in_update) || is_decided_by_someone_else(pg.table_name, field.name())
            {
                return None;
            }
            let kind = column_flag_kind(field.column_type());
            let related_table = match field {
                ModelField::Relation(rel) => Some(rel.target_table),
                ModelField::Column(col) => foreign_keys.get(col.name).copied(),
            };
            Some(WriteAttribute {
                field,
                kind,
                in_create,
                in_update,
                is_required: in_create && is_required_on_create(field),
                is_secret: is_secret_field(field, kind),
                related_table,
            })
        })
        .collect()
}

/// Whether the create schema requires the field (`isColumnRequiredOnCreate`): not one with a
/// default, a slug, the project's ID, or one of any value.
fn is_required_on_create(field: ModelField) -> bool {
    match field {
        ModelField::Column(col) => {
            let column_type = col.column_type.unwrap_or_default();
            let is_project_id = column_type == "Object ID"
                && col
                    .title
                    .is_some_and(|title| title.to_lowercase() == "project id");
            col.required
                && !col.default_on_create
                && !matches!(column_type, "Slug" | "JSON" | "File" | "Buffer")
                && !is_project_id
        }
        ModelField::Relation(rel) => rel.relation_type == "many-to-many" && rel.required,
    }
}

/// `getSecretKind`: hashed, encrypted or marked a secret, or text named as a credential.
fn is_secret_field(field: ModelField, kind: Option<FieldFlagKind>) -> bool {
    let ModelField::Column(col) = field else {
        return false;
    };
    col.hashed
        || matches!(col.column_type, Some("Hashed String" | "Password"))
        || col.encrypted
        || col.secret
        || (kind == Some(FieldFlagKind::String) && is_secret_field_name(col.name))
}

/// The last word of a field name that makes it a credential (`SECRET_LAST_WORDS`).
const SECRET_LAST_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "secrets",
    "token",
    "credential",
    "credentials",
];

/// What makes a `...Key` a credential (`SECRET_KEY_QUALIFIERS`).
const SECRET_KEY_QUALIFIERS: &[&str] = &[
    "secret",
    "api",
    "private",
    "auth",
    "priv",
    "access",
    "signing",
    "encryption",
    "client",
    "license",
    "master",
    "certificate",
];

/// Whether a field's name says it holds a credential, by its last words (`isSecretFieldName`
/// in `TerraformValues.ts`): `apiKey`, `webhookSecretKey`, `bearerToken`, not `apiKeyId`.
pub fn is_secret_field_name(name: &str) -> bool {
    // `name.replace(/([a-z\d])([A-Z])/g, "$1 $2")`, then the capital runs split.
    let chars: Vec<char> = name.chars().collect();
    let mut spaced = String::with_capacity(name.len() + 8);
    for (index, ch) in chars.iter().enumerate() {
        if index > 0
            && ch.is_ascii_uppercase()
            && (chars[index - 1].is_ascii_lowercase() || chars[index - 1].is_ascii_digit())
        {
            spaced.push(' ');
        }
        spaced.push(*ch);
    }
    let lower = split_capital_runs_before_words(&spaced, " ").to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|word| !word.is_empty())
        .collect();
    let Some(last) = words.last() else {
        return false;
    };
    let previous = words.len().checked_sub(2).map(|index| words[index]);
    SECRET_LAST_WORDS.contains(last)
        || (*last == "key" && previous.is_some_and(|word| SECRET_KEY_QUALIFIERS.contains(&word)))
        || (*last == "string" && previous == Some("community"))
}

/// Whether a column is decided by someone else (`PeopleByEmail.isDecidedBySomeoneElse`).
fn is_decided_by_someone_else(table_name: &str, column_name: &str) -> bool {
    column_name == "isOwnerNotified"
        || (table_name == "TeamMember"
            && matches!(
                column_name,
                "hasAcceptedInvitation" | "invitationAcceptedAt"
            ))
}

#[cfg(test)]
pub(super) fn column_flag_kind_for_test(col_type: &str) -> Option<FieldFlagKind> {
    column_flag_kind(col_type)
}

#[cfg(test)]
pub(super) fn flag_value_name_for_test(
    kind: FieldFlagKind,
    column_type: &str,
    names_records: bool,
) -> &'static str {
    flag_value_name(kind, column_type, names_records)
}

fn column_flag_kind(col_type: &str) -> Option<FieldFlagKind> {
    match col_type {
        "Boolean" => Some(FieldFlagKind::Bool),
        "Number"
        | "Positive Number"
        | "Small Positive Number"
        | "Big Positive Number"
        | "Small Number"
        | "Big Number" => Some(FieldFlagKind::Number),
        "Date" => Some(FieldFlagKind::DateTime),
        "Entity Array" => Some(FieldFlagKind::IdSet),
        "Array" => Some(FieldFlagKind::StringSet),
        "JSON" => Some(FieldFlagKind::Json),
        "Monitor Steps" => Some(FieldFlagKind::MonitorSteps),
        "File" | "Buffer" | "Entity" => None,
        "Object ID" | "Text" | "Long Text" | "Very Long Text" | "Name" | "Description" | "Slug"
        | "Markdown" | "HTML" | "JavaSCript" | "CSS" | "Email" | "Phone" | "Domain"
        | "Short URL" | "URL" | "One Time Password" | "Color" | "Version" | "IP" | "Port"
        | "Monitor Type" | "Workflow Status" | "Custom Field Type" | "Hashed String"
        | "Password" | "Permission" => Some(FieldFlagKind::String),
        _ => None,
    }
}

pub(super) fn related_cli_resource_name(target_table: &str) -> Option<String> {
    let target = ou_schema_ir::PG_TABLES
        .iter()
        .find(|t| t.table_name == target_table)?;
    if !target.enable_documentation || target.crud_api_path.is_none() {
        return None;
    }
    let has_any_op = !is_api_excluded_for_permissions(target.read_permissions())
        || !is_api_excluded_for_permissions(target.create_permissions())
        || !is_api_excluded_for_permissions(target.update_permissions())
        || !is_api_excluded_for_permissions(target.delete_permissions());
    has_any_op.then(|| cli_resource_name(target.table_name, target.singular_name))
}

/// What a flag of this kind takes, as its help writes it (`getValueName`).
fn flag_value_name(kind: FieldFlagKind, column_type: &str, names_records: bool) -> &'static str {
    match kind {
        FieldFlagKind::Number => "<number>",
        FieldFlagKind::Bool => "[true|false]",
        FieldFlagKind::DateTime => "<date>",
        FieldFlagKind::IdSet => "<ids>",
        FieldFlagKind::StringSet => "<values>",
        FieldFlagKind::Json | FieldFlagKind::MonitorSteps => "<json>",
        FieldFlagKind::String if column_type == "Object ID" || names_records => "<id>",
        FieldFlagKind::String => match column_type {
            "Color" => "<color>",
            "Email" => "<email>",
            "Short URL" | "URL" => "<url>",
            "Phone" => "<phone>",
            "Domain" => "<domain>",
            "Permission" => "<permission>",
            _ => "<text>",
        },
    }
}

/// Every CLI field flag for a resource, in the order the model declares its fields
/// (`getCliFieldFlags` in `CliCommands.ts`): the fields a create or an update may set
/// ([`write_attributes`]), less the ones the server fills in, those the command line cannot
/// write and those whose name the CLI uses itself; a person's ID with its email companion.
pub fn cli_field_flags(resource: &ResourceDescriptor) -> Vec<CliFieldFlagDescriptor> {
    let Some(pg) = resource.pg_table else {
        return Vec::new();
    };
    let mut flags = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for attribute in write_attributes(pg) {
        let name = attribute.field.name();
        // `canHaveFlag`.
        let Some(kind) = attribute.kind else {
            continue;
        };
        if SERVER_SET_COLUMNS.contains(&name) {
            continue;
        }
        let flag = to_cli_flag(name);
        // Two columns of one name in kebab case: the first keeps the flag.
        if !is_field_flag_allowed(&flag[2..]) || !seen.insert(flag.clone()) {
            continue;
        }
        let column_type = attribute.field.column_type();
        let is_list = kind == FieldFlagKind::IdSet;
        let person = (attribute.related_table == Some(PERSON_TABLE_NAME)
            && (is_list || kind == FieldFlagKind::String))
            .then(|| {
                let email_column_name = person_email_column_name(name, is_list);
                let email_flag = to_cli_flag(&email_column_name);
                is_field_flag_allowed(&email_flag[2..]).then(|| PersonField {
                    column_name: name,
                    flag: flag.clone(),
                    email_column_name,
                    email_flag,
                    is_list,
                    invites_by_email: INVITED_BY_EMAIL.contains(&(pg.table_name, name)),
                })
            })
            .flatten();
        if let Some(person) = &person {
            seen.insert(person.email_flag.clone());
        }
        let field = attribute.field;
        flags.push(CliFieldFlagDescriptor {
            column_name: name,
            value_name: flag_value_name(kind, column_type, attribute.related_table.is_some()),
            flag,
            kind,
            column_type,
            is_required: attribute.is_required,
            in_create: attribute.in_create,
            in_update: attribute.in_update,
            // `describeField`: the model's words, or its title.
            description: one_line(
                field
                    .description()
                    .filter(|text| !text.is_empty())
                    .unwrap_or(field.title()),
            ),
            related_resource: attribute.related_table.and_then(related_cli_resource_name),
            is_secret: attribute.is_secret,
            person,
        });
    }
    flags
}

/// A flag's help: what the field is for, then what the flag takes, and whether a create must
/// give it (`getCliFieldFlagHelp` in `CliCommands.ts`).
pub fn field_flag_help(flag: &CliFieldFlagDescriptor, op: FieldFlagOperation) -> String {
    let mut parts: Vec<String> = Vec::new();
    if op == FieldFlagOperation::Create && flag.is_required {
        parts.push(match &flag.person {
            Some(person) => format!("Required, or {}.", person.email_flag),
            None => "Required.".to_string(),
        });
    }
    if !flag.description.is_empty() {
        parts.push(with_full_stop(&flag.description));
    }
    match (flag.kind, &flag.related_resource) {
        (FieldFlagKind::IdSet, Some(related)) => parts.push(format!(
            "IDs separated by commas, from `oneuptime {related} list`."
        )),
        (FieldFlagKind::IdSet, None) => parts.push("IDs separated by commas.".to_string()),
        (FieldFlagKind::StringSet, _) => {
            parts.push("Values separated by commas, or a JSON array.".to_string())
        }
        (FieldFlagKind::Json | FieldFlagKind::MonitorSteps, _) => parts.push("JSON.".to_string()),
        (FieldFlagKind::DateTime, _) => {
            parts.push("A date and time, such as 2026-11-01T10:00:00Z.".to_string())
        }
        (_, Some(related)) => parts.push(format!("An ID from `oneuptime {related} list`.")),
        (_, None) => {}
    }
    if flag.is_secret {
        parts.push("Secret: OneUptime never shows it again.".to_string());
    }
    parts.join(" ")
}

/// The text, ending in a full stop unless it ends in one, `!`, `?` or `)` (`withFullStop`).
fn with_full_stop(text: &str) -> String {
    if text.ends_with(['.', '!', '?', ')']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}

/// What a person's email companion says it is (`describePersonEmail` in `PeopleByEmail.ts`):
/// `id_name` is the flag it sits beside.
pub fn describe_person_email(id_name: &str, is_list: bool, invites_by_email: bool) -> String {
    if is_list {
        return format!("The email addresses of the people in `{id_name}`, instead of their IDs: each one of someone in this project, or invited to it. Give one of the two.");
    }
    if invites_by_email {
        return format!("The email address of the person in `{id_name}`, instead of their ID. Someone who is not in the project yet is invited to it, as the dashboard's Invite does: OneUptime emails them, and they join when they accept. Give one of the two.");
    }
    format!("The email address of the person in `{id_name}`, instead of their ID: someone in this project, or invited to it. Give one of the two.")
}

/// The columns of a resource that name people (derived from [`cli_field_flags`]).
pub fn person_fields(resource: &ResourceDescriptor) -> Vec<PersonField> {
    cli_field_flags(resource)
        .into_iter()
        .filter_map(|flag| flag.person)
        .collect()
}

/// The columns of a resource that name people for a specific write operation (`Create` or `Update`).
pub fn person_fields_for(
    resource: &ResourceDescriptor,
    op: FieldFlagOperation,
) -> Vec<PersonField> {
    cli_field_flags(resource)
        .into_iter()
        .filter(|f| match op {
            FieldFlagOperation::Create => f.in_create,
            FieldFlagOperation::Update => f.in_update,
        })
        .filter_map(|f| f.person)
        .collect()
}

/// The fields a create's or an update's field flags give (`readFieldFlags` in `FieldFlags.ts`).
pub fn parse_dynamic_field_flags_for(
    resource: &ResourceDescriptor,
    op: FieldFlagOperation,
    parsed: &Parsed,
) -> Result<ParsedFieldFlags, CliError> {
    let mut fields = BTreeMap::new();
    for desc in cli_field_flags(resource) {
        let allowed = match op {
            FieldFlagOperation::Create => desc.in_create,
            FieldFlagOperation::Update => desc.in_update,
        };
        if !allowed {
            continue;
        }
        if let Some(given) = parsed.given(&desc.flag) {
            fields.insert(
                desc.column_name.to_string(),
                parse_cli_field_value(&desc, given)?,
            );
        }
        if let Some(ref person) = desc.person {
            if let Some(val) = parsed.text(&person.email_flag) {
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
        }
    }
    Ok(ParsedFieldFlags { fields })
}

/// Convenience wrapper for parsing create field flags.
pub fn parse_dynamic_field_flags(
    resource: &ResourceDescriptor,
    parsed: &Parsed,
) -> Result<ParsedFieldFlags, CliError> {
    parse_dynamic_field_flags_for(resource, FieldFlagOperation::Create, parsed)
}

/// The options a create's or an update's field flags add, with their help (`addFieldFlags`):
/// each field's flag, then its person's email companion.
pub fn field_flag_options_for(
    resource: &ResourceDescriptor,
    op: FieldFlagOperation,
) -> Vec<OptionSpec> {
    let mut options = Vec::new();
    for desc in cli_field_flags(resource) {
        let allowed = match op {
            FieldFlagOperation::Create => desc.in_create,
            FieldFlagOperation::Update => desc.in_update,
        };
        if !allowed {
            continue;
        }
        options.push(
            OptionSpec::new(&format!("{} {}", desc.flag, desc.value_name))
                .describe(&field_flag_help(&desc, op)),
        );
        if let Some(person) = &desc.person {
            let value_name = if person.is_list {
                "<emails>"
            } else {
                "<email>"
            };
            options.push(
                OptionSpec::new(&format!("{} {value_name}", person.email_flag)).describe(
                    &describe_person_email(&desc.flag, person.is_list, person.invites_by_email),
                ),
            );
        }
    }
    options
}

/// The options a create's field flags add.
pub fn field_flag_options(resource: &ResourceDescriptor) -> Vec<OptionSpec> {
    field_flag_options_for(resource, FieldFlagOperation::Create)
}

/// Whether a permission list excludes an API endpoint/resource (`isApiExcludedForPermissions`).
pub(super) fn is_api_excluded_for_permissions(perms: &[&str]) -> bool {
    perms.is_empty() || perms.iter().all(|p| matches!(*p, "Public" | "CurrentUser"))
}

pub(super) fn all_column_names(resource: &ResourceDescriptor) -> BTreeSet<&'static str> {
    match (resource.pg_table, resource.ch_table) {
        (Some(pg), _) => pg.columns().iter().map(|c| c.name).collect(),
        (None, Some(ch)) => ch.columns().iter().map(|c| c.key).collect(),
        (None, None) => BTreeSet::new(),
    }
}

pub(super) fn action_spec_for_path(api_path: &str) -> Option<ActionSpecKind> {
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
