//! Hooks for `Form` (Node's `FormService`).
//!
//! - On create:
//!   - strips any caller-supplied `shareKey` (and stamps a fresh UUIDv4 in `on_create_permitted`,
//!     after column permission checks, so `shareKey` is always server-minted);
//!   - defaults `targetType` to `"Incident"` when absent or null, validates `targetType`, and
//!     verifies the caller may create records of that target;
//!   - populates default `fields` (`getDefaultFormFields(targetType)`) when absent or null;
//!   - validates `fields` (including duplicate `targetField`, `customFieldId`, `submitterField`,
//!     conditional visibility rules, and target-required fields), `targetSettings`, `templates`,
//!     `ipWhitelist`, and branding image files (`logoFileId`/`logoFile`, `faviconFileId`/`faviconFile`).
//! - On update:
//!   - validates `shareKey` (must be a non-empty valid UUID), `targetType`, `fields`,
//!     `targetSettings`, `templates`, `ipWhitelist`, and branding image files against each
//!     matched form's effective target and project.

use crate::js;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ou_db_pg::relation_id;
use ou_db_pg::table_permission::{
    check_table_level_block_permissions, check_table_level_permissions, ModelPermissions,
};
use ou_db_pg::{
    decode_bytea_value, CreateBy, DatabaseRequestType, DbError, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use url::Url;
use uuid::Uuid;

/// Refusal when `Form.shareKey` on update is missing or not a UUID.
pub const FORM_SHARE_KEY_MESSAGE: &str =
    "Share Key must be a UUID, such as the one the dashboard's Reset Link generates.";

/// Refusal when `Form.targetType` is not one of the supported target types.
pub const FORM_TARGET_TYPE_MESSAGE: &str =
    "Creates must be Incident, Alert or ScheduledMaintenance.";

const FORM_MAX_FIELDS: usize = 50;
const FORM_FIELD_LABEL_MAX_LENGTH: usize = 200;
const FORM_FIELD_HELP_TEXT_MAX_LENGTH: usize = 1000;
const FORM_QUESTION_MAX_OPTIONS: usize = 100;
const FORM_QUESTION_OPTION_MAX_LENGTH: usize = 100;
const FORM_FIELD_MAX_ALLOWED_OPTIONS: usize = 100;
const FORM_MAX_LISTED_PROBLEMS: usize = 8;

const FORM_TARGET_SETTING_MAX_IDS: usize = 100;
const WEBHOOK_URL_MAX_LENGTH: usize = 2048;

const FORM_MAX_TEMPLATES: usize = 50;
const FORM_TEMPLATE_NAME_MAX_LENGTH: usize = 100;
const FORM_TEMPLATE_ANSWER_MAX_LENGTH: usize = 20_000;
const FORM_TEMPLATE_MAX_CHOICES: usize = 100;

const IP_ALLOWLIST_MAX_PROBLEMS: usize = 5;
const IP_ALLOWLIST_MAX_QUOTED_LENGTH: usize = 80;
const IP_ALLOWLIST_HINT: &str =
    "Put one IPv4 or IPv6 address, or one IPv4 range such as 10.0.0.0/8, on each line.";

const FORM_LOGO_MAX_BYTES: usize = 512 * 1024;
const FORM_FAVICON_MAX_BYTES: usize = 128 * 1024;

const FORM_LOGO_IMAGE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/svg+xml",
];

const FORM_FAVICON_IMAGE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/svg+xml",
    "image/x-icon",
];

const FORM_QUESTION_TYPES: &[&str] = &[
    "Text",
    "LongText",
    "Markdown",
    "Number",
    "Dropdown",
    "MultiSelectDropdown",
    "Boolean",
    "Date",
    "DateTime",
    "File",
    "MultipleFiles",
];

const FORM_CHOICE_QUESTION_TYPES: &[&str] = &["Dropdown", "MultiSelectDropdown"];
const FORM_FIELD_SOURCES: &[&str] = &["Question", "TargetField", "TargetCustomField", "Submitter"];
const FORM_SUBMITTER_FIELDS: &[&str] = &["Name", "Email"];
const FORM_FIELD_VISIBILITY_OPERATORS: &[&str] =
    &["equals", "not-equals", "is-not-empty", "is-empty"];
const FORM_TEMPLATE_FIELD_SETTINGS: &[&str] = &["Required", "Optional", "Hidden"];

/// What a form's submissions create (`FormTargetType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormTargetType {
    /// Creates an `Incident`.
    Incident,
    /// Creates an `Alert`.
    Alert,
    /// Creates a `ScheduledMaintenance`.
    ScheduledMaintenance,
}

impl FormTargetType {
    /// Parses a stored/wire target type name exactly.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Incident" => Some(Self::Incident),
            "Alert" => Some(Self::Alert),
            "ScheduledMaintenance" => Some(Self::ScheduledMaintenance),
            _ => None,
        }
    }

    /// Canonical string value stored in `Form.targetType`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    const fn noun_with_article(self) -> &'static str {
        match self {
            Self::Incident => "an incident",
            Self::Alert => "an alert",
            Self::ScheduledMaintenance => "a maintenance event",
        }
    }

    const fn target_table_name(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    const fn permission_prefix(self) -> &'static str {
        match self {
            Self::Incident => {
                "Only people who may create incidents can set up a form that creates them."
            }
            Self::Alert => "Only people who may create alerts can set up a form that creates them.",
            Self::ScheduledMaintenance => {
                "Only people who may create maintenance events can set up a form that creates them."
            }
        }
    }

    const fn title_max_length(self) -> usize {
        match self {
            Self::Incident | Self::Alert => 500,
            Self::ScheduledMaintenance => 100,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct TargetFieldDef {
    key: &'static str,
    title: &'static str,
    default_label: &'static str,
    default_help_text: Option<&'static str>,
    is_choice: bool,
    must_choose_options: bool,
    is_required_by_target: bool,
    has_default: bool,
}

const INCIDENT_TARGET_FIELDS: &[TargetFieldDef] = &[
    TargetFieldDef {
        key: "title",
        title: "Title",
        default_label: "Title",
        default_help_text: Some("A short summary of what is wrong."),
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "description",
        title: "Description",
        default_label: "Description",
        default_help_text: Some("What happened, who is affected and what you have tried."),
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
    TargetFieldDef {
        key: "incidentSeverityId",
        title: "Severity",
        default_label: "Severity",
        default_help_text: None,
        is_choice: true,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "monitors",
        title: "Monitors",
        default_label: "Affected Monitors",
        default_help_text: None,
        is_choice: true,
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "labels",
        title: "Labels",
        default_label: "Labels",
        default_help_text: None,
        is_choice: true,
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "impactStartedAt",
        title: "Impact Started At",
        default_label: "When did it start?",
        default_help_text: None,
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
];

const ALERT_TARGET_FIELDS: &[TargetFieldDef] = &[
    TargetFieldDef {
        key: "title",
        title: "Title",
        default_label: "Title",
        default_help_text: Some("A short summary of what needs a look."),
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "description",
        title: "Description",
        default_label: "Description",
        default_help_text: Some("What you noticed, where, and since when."),
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
    TargetFieldDef {
        key: "alertSeverityId",
        title: "Severity",
        default_label: "Severity",
        default_help_text: None,
        is_choice: true,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "monitor",
        title: "Monitor",
        default_label: "Affected Monitor",
        default_help_text: None,
        is_choice: true,
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "labels",
        title: "Labels",
        default_label: "Labels",
        default_help_text: None,
        is_choice: true,
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "impactStartedAt",
        title: "Impact Started At",
        default_label: "When did it start?",
        default_help_text: None,
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
];

const SCHEDULED_MAINTENANCE_TARGET_FIELDS: &[TargetFieldDef] = &[
    TargetFieldDef {
        key: "title",
        title: "Title",
        default_label: "Title",
        default_help_text: Some("A short summary of the maintenance."),
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "description",
        title: "Description",
        default_label: "Description",
        default_help_text: Some("What will change, and what people should expect."),
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
    TargetFieldDef {
        key: "startsAt",
        title: "Starts At",
        default_label: "Starts At",
        default_help_text: None,
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: false,
    },
    TargetFieldDef {
        key: "endsAt",
        title: "Ends At",
        default_label: "Ends At",
        default_help_text: None,
        is_choice: false,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: false,
    },
    TargetFieldDef {
        key: "monitors",
        title: "Monitors",
        default_label: "Affected Monitors",
        default_help_text: None,
        is_choice: true,
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "statusPages",
        title: "Status Pages",
        default_label: "Status Pages",
        default_help_text: None,
        is_choice: true,
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "labels",
        title: "Labels",
        default_label: "Labels",
        default_help_text: None,
        is_choice: true,
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
];

fn target_fields(target_type: FormTargetType) -> &'static [TargetFieldDef] {
    match target_type {
        FormTargetType::Incident => INCIDENT_TARGET_FIELDS,
        FormTargetType::Alert => ALERT_TARGET_FIELDS,
        FormTargetType::ScheduledMaintenance => SCHEDULED_MAINTENANCE_TARGET_FIELDS,
    }
}

fn find_target_field(target_type: FormTargetType, key: &str) -> Option<&'static TargetFieldDef> {
    target_fields(target_type).iter().find(|def| def.key == key)
}

#[derive(Debug, Clone, Copy)]
enum SettingKind {
    Title,
    Id,
    Ids,
    Boolean,
    Url,
}

#[derive(Debug, Clone, Copy)]
struct SettingDef {
    key: &'static str,
    title: &'static str,
    kind: SettingKind,
}

const INCIDENT_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "defaultTitle",
        title: "Default Title",
        kind: SettingKind::Title,
    },
    SettingDef {
        key: "incidentSeverityId",
        title: "Severity",
        kind: SettingKind::Id,
    },
    SettingDef {
        key: "incidentTemplateId",
        title: "Incident Template",
        kind: SettingKind::Id,
    },
    SettingDef {
        key: "monitorIds",
        title: "Monitors",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "labelIds",
        title: "Labels",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "onCallDutyPolicyIds",
        title: "On-Call Policies",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "ownerUserIds",
        title: "Owner Users",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "ownerTeamIds",
        title: "Owner Teams",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "webhookUrl",
        title: "Webhook URL",
        kind: SettingKind::Url,
    },
    SettingDef {
        key: "triggerWorkflowId",
        title: "Trigger Workflow",
        kind: SettingKind::Id,
    },
];

const SCHEDULED_MAINTENANCE_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "defaultTitle",
        title: "Default Title",
        kind: SettingKind::Title,
    },
    SettingDef {
        key: "monitorIds",
        title: "Monitors",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "statusPageIds",
        title: "Status Pages",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "labelIds",
        title: "Labels",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "ownerUserIds",
        title: "Owner Users",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "ownerTeamIds",
        title: "Owner Teams",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "showOnStatusPages",
        title: "Show on Status Pages",
        kind: SettingKind::Boolean,
    },
    SettingDef {
        key: "notifySubscribers",
        title: "Notify Subscribers",
        kind: SettingKind::Boolean,
    },
    SettingDef {
        key: "webhookUrl",
        title: "Webhook URL",
        kind: SettingKind::Url,
    },
    SettingDef {
        key: "triggerWorkflowId",
        title: "Trigger Workflow",
        kind: SettingKind::Id,
    },
];

const ALERT_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "defaultTitle",
        title: "Default Title",
        kind: SettingKind::Title,
    },
    SettingDef {
        key: "alertSeverityId",
        title: "Severity",
        kind: SettingKind::Id,
    },
    SettingDef {
        key: "alertStateId",
        title: "Initial State",
        kind: SettingKind::Id,
    },
    SettingDef {
        key: "monitorId",
        title: "Monitor",
        kind: SettingKind::Id,
    },
    SettingDef {
        key: "labelIds",
        title: "Labels",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "onCallDutyPolicyIds",
        title: "On-Call Policies",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "ownerUserIds",
        title: "Owner Users",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "ownerTeamIds",
        title: "Owner Teams",
        kind: SettingKind::Ids,
    },
    SettingDef {
        key: "webhookUrl",
        title: "Webhook URL",
        kind: SettingKind::Url,
    },
    SettingDef {
        key: "triggerWorkflowId",
        title: "Trigger Workflow",
        kind: SettingKind::Id,
    },
];

fn target_settings_defs(target_type: FormTargetType) -> &'static [SettingDef] {
    match target_type {
        FormTargetType::Incident => INCIDENT_SETTINGS,
        FormTargetType::Alert => ALERT_SETTINGS,
        FormTargetType::ScheduledMaintenance => SCHEDULED_MAINTENANCE_SETTINGS,
    }
}

#[derive(Debug, Clone, Copy)]
struct BrandingImageDef {
    id_column: &'static str,
    relation_column: &'static str,
    name: &'static str,
    allowed_types: &'static [&'static str],
    max_bytes: usize,
    type_message: &'static str,
    too_large_message: &'static str,
    not_found_message: &'static str,
}

const BRANDING_IMAGES: &[BrandingImageDef] = &[
    BrandingImageDef {
        id_column: "logoFileId",
        relation_column: "logoFile",
        name: "logo",
        allowed_types: FORM_LOGO_IMAGE_TYPES,
        max_bytes: FORM_LOGO_MAX_BYTES,
        type_message: "The logo must be a PNG, JPEG, GIF, WebP or SVG image.",
        too_large_message: "The logo must be 512 KB or smaller.",
        not_found_message: "The logo's file could not be found. Upload the logo again.",
    },
    BrandingImageDef {
        id_column: "faviconFileId",
        relation_column: "faviconFile",
        name: "favicon",
        allowed_types: FORM_FAVICON_IMAGE_TYPES,
        max_bytes: FORM_FAVICON_MAX_BYTES,
        type_message: "The favicon must be a PNG, JPEG, GIF, WebP, SVG or ICO image.",
        too_large_message: "The favicon must be 128 KB or smaller.",
        not_found_message: "The favicon's file could not be found. Upload the favicon again.",
    },
];

#[derive(Debug, Clone)]
struct BrandingCheckForm {
    project_id: Option<String>,
    logo_file_id: Option<String>,
    favicon_file_id: Option<String>,
}

#[derive(Debug, Clone)]
struct FileFacts {
    file_type: String,
    size: usize,
    project_id: Option<String>,
}

/// Model hooks for `Form`.
#[derive(Clone, Default)]
pub struct FormHooks {
    postgres: Option<PgPool>,
}

impl std::fmt::Debug for FormHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FormHooks")
            .field("postgres", &self.postgres.is_some())
            .finish()
    }
}

impl FormHooks {
    /// Creates `FormHooks` backed by an optional PostgreSQL pool for branding file metadata checks.
    pub fn new(postgres: Option<PgPool>) -> Self {
        Self { postgres }
    }

    async fn load_file_facts(
        &self,
        ctx: HookContext<'_>,
        file_id: &str,
    ) -> Result<Option<FileFacts>, DbError> {
        let Ok(uuid) = Uuid::parse_str(file_id) else {
            return Ok(None);
        };
        if let Some(pool) = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        {
            let row = sqlx::query(
                r#"SELECT "fileType", octet_length("file")::bigint AS "size", "projectId"::text AS "projectId"
                   FROM "File"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uuid)
            .fetch_optional(pool)
            .await
            .map_err(|err| DbError::Database(err.to_string()))?;
            let Some(row) = row else {
                return Ok(None);
            };
            let file_type: String = row.try_get("fileType").unwrap_or_default();
            let size_i64: i64 = row.try_get("size").unwrap_or(0);
            let size = usize::try_from(size_i64).unwrap_or(0);
            let project_id: Option<String> = row.try_get("projectId").ok().flatten();
            return Ok(Some(FileFacts {
                file_type,
                size,
                project_id,
            }));
        }

        let Some(file_table) = find_pg_table("File") else {
            return Ok(None);
        };
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("fileType".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("file".to_string(), Value::Bool(true)),
        ]);
        let found = ctx
            .service
            .find_one_by_id(file_table, uuid, Some(&select), &root_no_hooks())
            .await?;
        let Some(row) = found else {
            return Ok(None);
        };
        let file_type = row
            .get("fileType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let project_id = row
            .get("projectId")
            .and_then(relation_id::read)
            .map(|id| id.to_ascii_lowercase());
        let size = row.get("file").map_or(0, byte_length_of_file_value);
        Ok(Some(FileFacts {
            file_type,
            size,
            project_id,
        }))
    }

    async fn assert_valid_branding_images(
        &self,
        ctx: HookContext<'_>,
        values: &mut PgRow,
        forms: &[BrandingCheckForm],
    ) -> Result<(), DbError> {
        for image in BRANDING_IMAGES {
            for key in [image.id_column, image.relation_column] {
                if values.get(key).and_then(Value::as_str) == Some("") {
                    values.insert(key.to_string(), Value::Null);
                }
            }

            let file_id = relation_id::read_consistent(
                values,
                &[image.id_column, image.relation_column],
                image.name,
            )?;
            let Some(file_id) = file_id else {
                continue;
            };

            let mut facts_cache: Option<Option<FileFacts>> = None;

            for form in forms {
                let held = match image.id_column {
                    "logoFileId" => form.logo_file_id.as_deref(),
                    _ => form.favicon_file_id.as_deref(),
                };
                if held.is_some_and(|h| h.eq_ignore_ascii_case(&file_id)) {
                    continue;
                }

                let facts = match &facts_cache {
                    Some(cached) => cached.as_ref(),
                    None => {
                        let loaded = if is_valid_uuid(&file_id) {
                            self.load_file_facts(ctx, &file_id).await?
                        } else {
                            None
                        };
                        facts_cache = Some(loaded);
                        facts_cache.as_ref().and_then(Option::as_ref)
                    }
                };

                let is_forms_own = match (
                    facts.and_then(|f| f.project_id.as_deref()),
                    form.project_id.as_deref(),
                ) {
                    (Some(file_proj), Some(form_proj)) => {
                        js::trim(file_proj).eq_ignore_ascii_case(js::trim(form_proj))
                    }
                    _ => false,
                };

                if !is_forms_own {
                    return Err(DbError::BadData(image.not_found_message.to_string()));
                }

                let Some(facts) = facts else {
                    return Err(DbError::BadData(image.not_found_message.to_string()));
                };

                let normalized_type = js::trim(&facts.file_type).to_ascii_lowercase();
                if !image.allowed_types.contains(&normalized_type.as_str()) {
                    return Err(DbError::BadData(image.type_message.to_string()));
                }
                if facts.size == 0 {
                    return Err(DbError::BadData(image.not_found_message.to_string()));
                }
                if facts.size > image.max_bytes {
                    return Err(DbError::BadData(image.too_large_message.to_string()));
                }
            }
        }
        Ok(())
    }
}

fn byte_length_of_file_value(value: &Value) -> usize {
    if let Ok(bytes) = decode_bytea_value("file", value) {
        return bytes.len();
    }
    if let Some(s) = value.as_str() {
        if let Ok(decoded) = BASE64_STANDARD.decode(s) {
            return decoded.len();
        }
        return s.len();
    }
    0
}

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn is_valid_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn normalize_uuid_value(value: &Value) -> Option<String> {
    let raw = match value {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
            map.get("value").and_then(Value::as_str)
        }
        _ => None,
    }?;
    let normalized = js::trim(raw).to_ascii_lowercase();
    is_valid_uuid(&normalized).then_some(normalized)
}

fn is_valid_field_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

/// Validates that `shareKey` on an update is a valid UUID (`assertValidShareKey`).
pub fn assert_valid_share_key(value: &Value) -> Result<(), DbError> {
    if normalize_uuid_value(value).is_none() {
        return Err(DbError::BadData(FORM_SHARE_KEY_MESSAGE.to_string()));
    }
    Ok(())
}

/// Returns the default questions for a newly created form of `target_type`
/// (`getDefaultFormFields`).
pub fn get_default_form_fields(target_type: FormTargetType) -> Value {
    let mut fields: Vec<Value> = Vec::new();

    for def in target_fields(target_type) {
        if def.key == "title"
            || def.key == "description"
            || (def.is_required_by_target && !def.has_default)
        {
            let is_required = def.key == "title" || (def.is_required_by_target && !def.has_default);
            let mut field = Map::new();
            field.insert("id".to_string(), Value::String(Uuid::new_v4().to_string()));
            field.insert(
                "source".to_string(),
                Value::String("TargetField".to_string()),
            );
            field.insert(
                "label".to_string(),
                Value::String(def.default_label.to_string()),
            );
            if let Some(help) = def.default_help_text {
                field.insert("helpText".to_string(), Value::String(help.to_string()));
            }
            field.insert("isRequired".to_string(), Value::Bool(is_required));
            field.insert(
                "targetField".to_string(),
                Value::String(def.key.to_string()),
            );
            fields.push(Value::Object(field));
        }
    }

    fields.push(json!({
        "id": Uuid::new_v4().to_string(),
        "source": "Submitter",
        "label": "Your Name",
        "isRequired": true,
        "submitterField": "Name",
    }));
    fields.push(json!({
        "id": Uuid::new_v4().to_string(),
        "source": "Submitter",
        "label": "Your Email",
        "isRequired": true,
        "submitterField": "Email",
    }));

    Value::Array(fields)
}

fn describe_form_field(index: usize, label: Option<&Value>) -> String {
    let text = label
        .and_then(Value::as_str)
        .map(js::trim)
        .map(|s| js::slice(s, 60))
        .unwrap_or("");
    if text.is_empty() {
        format!("Question {}", index + 1)
    } else {
        format!("Question {} (\"{text}\")", index + 1)
    }
}

fn parse_dropdown_options(serialized: Option<&str>) -> Vec<String> {
    let Some(raw) = serialized else {
        return Vec::new();
    };
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return Vec::new();
    }

    if trimmed.starts_with('[') {
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed) {
            let is_structured = items.iter().any(|item| {
                item.as_object()
                    .is_some_and(|obj| obj.contains_key("color"))
            });
            if is_structured {
                return items
                    .iter()
                    .filter_map(|item| match item {
                        Value::String(s) => {
                            let v = js::trim(s);
                            (!v.is_empty()).then(|| v.to_string())
                        }
                        Value::Object(obj) => obj
                            .get("value")
                            .or_else(|| obj.get("label"))
                            .and_then(Value::as_str)
                            .map(js::trim)
                            .filter(|v| !v.is_empty())
                            .map(ToString::to_string),
                        _ => None,
                    })
                    .collect();
            }
        }
    }

    trimmed
        .split('\n')
        .map(js::trim)
        .filter(|line| !line.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn format_problem_list(problems: &[String], max_listed: usize) -> String {
    let shown: String = problems
        .iter()
        .take(max_listed)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let more = problems.len().saturating_sub(max_listed);
    if more > 0 {
        let word = if more == 1 { "problem" } else { "problems" };
        format!("{shown} And {more} more {word}.")
    } else {
        shown
    }
}

/// Validates `Form.fields` against `target_type` (`validateFormFields`).
pub fn validate_form_fields(value: &Value, target_type: FormTargetType) -> Option<String> {
    if value.is_null() {
        return None;
    }

    let Some(items) = value.as_array() else {
        return Some("Fields must be a list of questions.".to_string());
    };

    if items.len() > FORM_MAX_FIELDS {
        return Some(format!(
            "A form cannot have more than {FORM_MAX_FIELDS} questions."
        ));
    }

    let mut problems: Vec<String> = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    let mut target_field_keys: HashSet<String> = HashSet::new();
    let mut custom_field_ids: HashSet<String> = HashSet::new();
    let mut submitter_fields: HashSet<String> = HashSet::new();

    for (index, entry) in items.iter().enumerate() {
        let Some(obj) = entry.as_object() else {
            problems.push(format!(
                "{} must be an object.",
                describe_form_field(index, None)
            ));
            continue;
        };

        let name = describe_form_field(index, obj.get("label"));
        match obj.get("id").and_then(Value::as_str) {
            Some(id) if is_valid_field_id(id) => {
                if !ids.insert(id.to_string()) {
                    problems.push(format!("{name} has the same id as another question."));
                }
            }
            _ => {
                problems.push(format!(
                    "{name} needs an id of letters, digits, \"-\" and \"_\", starting with a letter or digit, at most 64 characters."
                ));
            }
        }

        let Some(source) = obj
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| FORM_FIELD_SOURCES.contains(s))
        else {
            problems.push(format!(
                "{name} must have one of these sources: {}.",
                FORM_FIELD_SOURCES.join(", ")
            ));
            continue;
        };

        // Common properties
        match obj.get("label").and_then(Value::as_str) {
            Some(label) => {
                let trimmed = js::trim(label);
                if trimmed.is_empty() {
                    problems.push(format!("{name} needs a label."));
                } else if js::length(trimmed) > FORM_FIELD_LABEL_MAX_LENGTH {
                    problems.push(format!(
                        "{name}: the label cannot be more than {FORM_FIELD_LABEL_MAX_LENGTH} characters."
                    ));
                }
            }
            None => problems.push(format!("{name} needs a label.")),
        }

        if let Some(help) = obj.get("helpText").filter(|v| !v.is_null()) {
            match help.as_str() {
                Some(text) => {
                    if js::length(js::trim(text)) > FORM_FIELD_HELP_TEXT_MAX_LENGTH {
                        problems.push(format!(
                            "{name}: the help text cannot be more than {FORM_FIELD_HELP_TEXT_MAX_LENGTH} characters."
                        ));
                    }
                }
                None => problems.push(format!("{name}: the help text must be text.")),
            }
        }

        let is_required = obj.get("isRequired");
        if let Some(val) = is_required {
            if !val.is_boolean() {
                problems.push(format!("{name}: Required must be true or false."));
            }
        }

        if let Some(val) = obj.get("isHidden").filter(|v| !v.is_null()) {
            match val.as_bool() {
                None => problems.push(format!("{name}: Hidden must be true or false.")),
                Some(true) if is_required == Some(&Value::Bool(true)) => {
                    problems.push(format!(
                        "{name} is hidden, so it cannot be required: nobody is asked it."
                    ));
                }
                _ => {}
            }
        }

        // Source-specific checks
        match source {
            "Question" => check_question_field(obj, &name, &mut problems),
            "TargetField" => {
                check_target_field(obj, &name, target_type, &mut problems);
                if let Some(key) = obj
                    .get("targetField")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if !target_field_keys.insert(key.to_string()) {
                        problems.push(format!(
                            "{name} asks for a field another question already asks."
                        ));
                    }
                }
            }
            "TargetCustomField" => {
                let valid = obj
                    .get("customFieldId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| is_valid_uuid(&js::trim(s).to_ascii_lowercase()));
                if !valid {
                    problems.push(format!("{name} must name a custom field by its id."));
                }
                if let Some(key) = obj
                    .get("customFieldId")
                    .and_then(Value::as_str)
                    .map(|s| s.to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                {
                    if !custom_field_ids.insert(key) {
                        problems.push(format!(
                            "{name} asks for a custom field another question already asks."
                        ));
                    }
                }
            }
            "Submitter" => {
                let sf = obj.get("submitterField").and_then(Value::as_str);
                if sf.is_none_or(|s| !FORM_SUBMITTER_FIELDS.contains(&s)) {
                    problems.push(format!(
                        "{name} must ask for the submitter's {}.",
                        FORM_SUBMITTER_FIELDS.join(" or ").to_ascii_lowercase()
                    ));
                }
                if let Some(key) = sf.filter(|s| !s.is_empty()) {
                    if !submitter_fields.insert(key.to_string()) {
                        problems.push(format!(
                            "{name} asks for a submitter detail another question already asks."
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    // Conditional visibility rules (after all field IDs are collected)
    for (index, entry) in items.iter().enumerate() {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(raw_cond) = obj.get("visibleWhen").filter(|v| !v.is_null()) else {
            continue;
        };
        let name = describe_form_field(index, obj.get("label"));
        let Some(cond) = raw_cond.as_object() else {
            problems.push(format!("{name}: visibility condition must be an object."));
            continue;
        };
        match cond.get("fieldId").and_then(Value::as_str) {
            Some(fid) if ids.contains(fid) => {
                if obj.get("id").and_then(Value::as_str) == Some(fid) {
                    problems.push(format!(
                        "{name}: a question cannot depend on its own answer."
                    ));
                }
            }
            _ => {
                problems.push(format!(
                    "{name}: visibility condition must reference another question on this form."
                ));
            }
        }
        if cond
            .get("operator")
            .and_then(Value::as_str)
            .is_none_or(|op| !FORM_FIELD_VISIBILITY_OPERATORS.contains(&op))
        {
            problems.push(format!(
                "{name}: visibility condition operator must be one of: {}.",
                FORM_FIELD_VISIBILITY_OPERATORS.join(", ")
            ));
        }
        if let Some(cond_val) = cond.get("value").filter(|v| !v.is_null()) {
            if !cond_val.is_string() {
                problems.push(format!("{name}: visibility condition value must be text."));
            }
        }
    }

    // Target-required fields that have no default (e.g. ScheduledMaintenance startsAt / endsAt)
    for required in target_fields(target_type)
        .iter()
        .filter(|def| def.is_required_by_target && !def.has_default)
    {
        let asking = items.iter().find_map(|entry| {
            let obj = entry.as_object()?;
            let is_match = obj.get("source").and_then(Value::as_str) == Some("TargetField")
                && obj.get("targetField").and_then(Value::as_str) == Some(required.key);
            is_match.then_some(obj)
        });
        let noun = target_type.noun_with_article();
        match asking {
            None => problems.push(format!(
                "A form that creates {noun} must ask for {}.",
                required.title
            )),
            Some(obj) if obj.get("isHidden") == Some(&Value::Bool(true)) => {
                problems.push(format!(
                    "{} cannot be hidden: {noun} cannot be created without it.",
                    required.title
                ));
            }
            Some(obj) if !js::is_falsy(obj.get("visibleWhen")) => {
                problems.push(format!(
                    "{} cannot be conditional: {noun} cannot be created without it.",
                    required.title
                ));
            }
            Some(obj) if obj.get("isRequired") != Some(&Value::Bool(true)) => {
                problems.push(format!(
                    "{} must be required: {noun} cannot be created without it.",
                    required.title
                ));
            }
            Some(_) => {}
        }
    }

    if problems.is_empty() {
        None
    } else {
        Some(format_problem_list(&problems, FORM_MAX_LISTED_PROBLEMS))
    }
}

fn check_question_field(obj: &Map<String, Value>, name: &str, problems: &mut Vec<String>) {
    let Some(ty) = obj
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| FORM_QUESTION_TYPES.contains(s))
    else {
        problems.push(format!(
            "{name} must have one of these types: {}.",
            FORM_QUESTION_TYPES.join(", ")
        ));
        return;
    };

    if !FORM_CHOICE_QUESTION_TYPES.contains(&ty) {
        return;
    }

    let serialized = match obj.get("dropdownOptions") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => {
            problems.push(format!("{name}: its options must be text."));
            return;
        }
    };

    let options = parse_dropdown_options(serialized);
    if options.is_empty() {
        problems.push(format!("{name} needs at least one option to choose from."));
        return;
    }
    if options.len() > FORM_QUESTION_MAX_OPTIONS {
        problems.push(format!(
            "{name} cannot have more than {FORM_QUESTION_MAX_OPTIONS} options."
        ));
    }
    if options
        .iter()
        .any(|opt| js::length(opt) > FORM_QUESTION_OPTION_MAX_LENGTH)
    {
        problems.push(format!(
            "{name}: an option cannot be more than {FORM_QUESTION_OPTION_MAX_LENGTH} characters."
        ));
    }
    let unique: HashSet<&str> = options.iter().map(String::as_str).collect();
    if unique.len() != options.len() {
        problems.push(format!("{name} lists the same option twice."));
    }
}

fn check_target_field(
    obj: &Map<String, Value>,
    name: &str,
    target_type: FormTargetType,
    problems: &mut Vec<String>,
) {
    let def = obj
        .get("targetField")
        .and_then(Value::as_str)
        .and_then(|key| find_target_field(target_type, key));
    let Some(def) = def else {
        let keys: Vec<&str> = target_fields(target_type).iter().map(|d| d.key).collect();
        problems.push(format!(
            "{name} is linked to a field {} does not have. Fields it can be linked to: {}.",
            target_type.noun_with_article(),
            keys.join(", ")
        ));
        return;
    };

    let allowed = obj.get("allowedOptionIds");
    if !def.is_choice {
        let is_empty_or_absent = match allowed {
            None | Some(Value::Null) => true,
            Some(Value::Array(arr)) => arr.is_empty(),
            _ => false,
        };
        if !is_empty_or_absent {
            problems.push(format!(
                "{name}: {} is not answered by choosing, so it takes no allowed options.",
                def.title
            ));
        }
        return;
    }

    let entries = match allowed {
        None | Some(Value::Null) => &[],
        Some(Value::Array(arr)) => arr.as_slice(),
        Some(_) => {
            problems.push(format!("{name}: the allowed options must be a list."));
            return;
        }
    };

    if entries.len() > FORM_FIELD_MAX_ALLOWED_OPTIONS {
        problems.push(format!(
            "{name} cannot offer more than {FORM_FIELD_MAX_ALLOWED_OPTIONS} options."
        ));
        return;
    }

    let any_invalid = entries.iter().any(|entry| {
        entry
            .as_str()
            .is_none_or(|s| !is_valid_uuid(&js::trim(s).to_ascii_lowercase()))
    });
    if any_invalid {
        problems.push(format!("{name}: every allowed option must be an id."));
        return;
    }

    if def.must_choose_options && entries.is_empty() {
        problems.push(format!(
            "{name}: choose which {} the form offers. A public form only lists the ones you choose.",
            def.title.to_ascii_lowercase()
        ));
    }
}

/// Validates `Form.targetSettings` against `target_type` (`validateFormTargetSettings`).
pub fn validate_form_target_settings(value: &Value, target_type: FormTargetType) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let Some(obj) = value.as_object() else {
        return Some("Target settings must be an object.".to_string());
    };

    let defs = target_settings_defs(target_type);
    let mut problems: Vec<String> = Vec::new();
    let target = target_type.noun_with_article();

    for (key, raw) in obj {
        let Some(def) = defs.iter().find(|candidate| candidate.key == key) else {
            let allowed_keys: Vec<&str> = defs.iter().map(|d| d.key).collect();
            problems.push(format!(
                "\"{}\" is not a setting of forms that create {target}. Settings: {}.",
                js::slice(key, 60),
                allowed_keys.join(", ")
            ));
            continue;
        };

        if raw.is_null() {
            continue;
        }

        match def.kind {
            SettingKind::Title => match raw.as_str() {
                None => problems.push(format!("{} must be text.", def.title)),
                Some(text) => {
                    let max_len = target_type.title_max_length();
                    if js::length(js::trim(text)) > max_len {
                        problems.push(format!(
                            "{} cannot be more than {max_len} characters.",
                            def.title
                        ));
                    }
                }
            },
            SettingKind::Id => {
                if raw.as_str() != Some("") && normalize_uuid_value(raw).is_none() {
                    problems.push(format!("{} must be an id.", def.title));
                }
            }
            SettingKind::Ids => match raw.as_array() {
                None => problems.push(format!("{} must be a list of ids.", def.title)),
                Some(arr) if arr.len() > FORM_TARGET_SETTING_MAX_IDS => {
                    problems.push(format!(
                        "{} cannot name more than {FORM_TARGET_SETTING_MAX_IDS} records.",
                        def.title
                    ));
                }
                Some(arr) if arr.iter().any(|item| normalize_uuid_value(item).is_none()) => {
                    problems.push(format!("{} must be a list of ids.", def.title));
                }
                Some(_) => {}
            },
            SettingKind::Boolean => {
                if !raw.is_boolean() {
                    problems.push(format!("{} must be true or false.", def.title));
                }
            }
            SettingKind::Url => match raw.as_str() {
                None => problems.push(format!("{} must be a valid URL.", def.title)),
                Some(text) => {
                    let trimmed = js::trim(text);
                    if !trimmed.is_empty() {
                        let lower = trimmed.to_ascii_lowercase();
                        if js::length(trimmed) > WEBHOOK_URL_MAX_LENGTH {
                            problems.push(format!(
                                "{} cannot be more than {WEBHOOK_URL_MAX_LENGTH} characters.",
                                def.title
                            ));
                        } else if !lower.starts_with("http://") && !lower.starts_with("https://") {
                            problems.push(format!(
                                "{} must start with http:// or https://.",
                                def.title
                            ));
                        } else {
                            match Url::parse(trimmed) {
                                Ok(parsed)
                                    if parsed.scheme() == "http" || parsed.scheme() == "https" => {}
                                Ok(_) => problems.push(format!(
                                    "{} must start with http:// or https://.",
                                    def.title
                                )),
                                Err(_) => {
                                    problems.push(format!("{} must be a valid URL.", def.title))
                                }
                            }
                        }
                    }
                }
            },
        }
    }

    if problems.is_empty() {
        None
    } else {
        Some(problems.join(" "))
    }
}

fn describe_form_template(index: usize, name: Option<&Value>) -> String {
    let text = name
        .and_then(Value::as_str)
        .map(js::trim)
        .map(|s| js::slice(s, 60))
        .unwrap_or("");
    if text.is_empty() {
        format!("Template {}", index + 1)
    } else {
        format!("Template {} (\"{text}\")", index + 1)
    }
}

fn is_template_answer_scalar(value: &Value) -> bool {
    match value {
        Value::String(_) | Value::Bool(_) => true,
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        _ => false,
    }
}

fn is_template_answer_value(value: &Value) -> bool {
    match value {
        Value::String(s) => js::length(s) <= FORM_TEMPLATE_ANSWER_MAX_LENGTH,
        Value::Array(items) => {
            items.len() <= FORM_TEMPLATE_MAX_CHOICES
                && items.iter().all(|entry| {
                    is_template_answer_scalar(entry)
                        && entry
                            .as_str()
                            .is_none_or(|s| js::length(s) <= FORM_TEMPLATE_ANSWER_MAX_LENGTH)
                })
        }
        other => is_template_answer_scalar(other),
    }
}

/// Validates `Form.templates` (`validateFormTemplates`).
pub fn validate_form_templates(value: &Value) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let Some(items) = value.as_array() else {
        return Some("Templates must be a list.".to_string());
    };
    if items.len() > FORM_MAX_TEMPLATES {
        return Some(format!(
            "A form cannot have more than {FORM_MAX_TEMPLATES} templates."
        ));
    }

    let mut problems: Vec<String> = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    let mut names: HashSet<String> = HashSet::new();
    let mut defaults: usize = 0;

    for (index, entry) in items.iter().enumerate() {
        let Some(obj) = entry.as_object() else {
            problems.push(format!(
                "{} must be an object.",
                describe_form_template(index, None)
            ));
            continue;
        };

        let label = describe_form_template(index, obj.get("name"));

        match obj.get("id").and_then(Value::as_str) {
            Some(id) if is_valid_field_id(id) => {
                if !ids.insert(id.to_string()) {
                    problems.push(format!("{label} has the same id as another template."));
                }
            }
            _ => {
                problems.push(format!(
                    "{label} needs an id of letters, digits, \"-\" and \"_\", starting with a letter or digit, at most 64 characters."
                ));
            }
        }

        match obj.get("name").and_then(Value::as_str) {
            Some(name) => {
                let trimmed = js::trim(name);
                if trimmed.is_empty() {
                    problems.push(format!("{label} needs a name."));
                } else if js::length(trimmed) > FORM_TEMPLATE_NAME_MAX_LENGTH {
                    problems.push(format!(
                        "{label}: the name cannot be more than {FORM_TEMPLATE_NAME_MAX_LENGTH} characters."
                    ));
                } else if !names.insert(trimmed.to_ascii_lowercase()) {
                    problems.push(format!("{label} has the same name as another template."));
                }
            }
            None => problems.push(format!("{label} needs a name.")),
        }

        if let Some(is_default) = obj.get("isDefault").filter(|v| !v.is_null()) {
            match is_default.as_bool() {
                None => problems.push(format!("{label}: Default must be true or false.")),
                Some(true) => defaults += 1,
                Some(false) => {}
            }
        }

        if let Some(fs) = obj.get("fieldSettings").filter(|v| !v.is_null()) {
            match fs.as_object() {
                None => problems.push(format!(
                    "{label}: its field settings must be an object keyed by question."
                )),
                Some(settings) => {
                    if settings.len() > FORM_MAX_FIELDS {
                        problems.push(format!(
                            "{label} cannot set more than {FORM_MAX_FIELDS} questions."
                        ));
                    } else if settings.keys().any(|k| !is_valid_field_id(k)) {
                        problems.push(format!(
                            "{label}: its field settings must be keyed by question id."
                        ));
                    } else if settings.values().any(|v| {
                        !v.is_null()
                            && v.as_str()
                                .is_none_or(|s| !FORM_TEMPLATE_FIELD_SETTINGS.contains(&s))
                    }) {
                        problems.push(format!(
                            "{label}: each field setting must be Required, Optional or Hidden."
                        ));
                    }
                }
            }
        }

        if let Some(answers) = obj.get("answers").filter(|v| !v.is_null()) {
            match answers.as_object() {
                None => problems.push(format!(
                    "{label}: its answers must be an object keyed by question."
                )),
                Some(map) => {
                    if map.len() > FORM_MAX_FIELDS {
                        problems.push(format!(
                            "{label} cannot answer more than {FORM_MAX_FIELDS} questions."
                        ));
                    } else if map.keys().any(|k| !is_valid_field_id(k)) {
                        problems.push(format!(
                            "{label}: its answers must be keyed by question id."
                        ));
                    } else if map.values().any(|v| !is_template_answer_value(v)) {
                        problems.push(format!(
                            "{label}: each answer must be text of at most {FORM_TEMPLATE_ANSWER_MAX_LENGTH} characters, a number, true or false, or a list of at most {FORM_TEMPLATE_MAX_CHOICES} of those."
                        ));
                    }
                }
            }
        }
    }

    if defaults > 1 {
        problems.push("Only one template can be the default.".to_string());
    }

    if problems.is_empty() {
        None
    } else {
        Some(format_problem_list(&problems, FORM_MAX_LISTED_PROBLEMS))
    }
}

fn quote_ip_entry(value: &str) -> String {
    if js::length(value) > IP_ALLOWLIST_MAX_QUOTED_LENGTH {
        format!(
            "\"{}...\"",
            js::slice(value, IP_ALLOWLIST_MAX_QUOTED_LENGTH)
        )
    } else {
        format!("\"{value}\"")
    }
}

fn get_ip_entry_problem(entry: &str) -> Option<String> {
    if let Ok(addr) = entry.parse::<IpAddr>() {
        if let IpAddr::V6(v6) = addr {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return Some(format!(
                    "is an IPv4 address written as an IPv6 address - write it as {v4}"
                ));
            }
        }
        return None;
    }

    if let Some((address, prefix)) = entry.split_once('/') {
        if !prefix.contains('/') {
            if address.parse::<Ipv6Addr>().is_ok() {
                return Some(
                    "is an IPv6 range, and only IPv4 ranges are supported - list each IPv6 address on a line of its own"
                        .to_string(),
                );
            }
            if address.parse::<Ipv4Addr>().is_ok()
                && (1..=2).contains(&prefix.len())
                && prefix.bytes().all(|b| b.is_ascii_digit())
            {
                if let Ok(len) = prefix.parse::<u8>() {
                    if len == 0 {
                        return Some(
                            "is a /0 range, which would match only its own address rather than every network - leave the list empty to allow every network"
                                .to_string(),
                        );
                    }
                    if len <= 32 {
                        return None;
                    }
                }
            }
        }
    }

    Some("is not an IP address or an IPv4 range".to_string())
}

/// Validates `Form.ipWhitelist` (`validateFormIpAllowlist`).
pub fn validate_form_ip_allowlist(value: &Value) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let Some(text) = value.as_str() else {
        return Some(format!("IP Allowlist must be text. {IP_ALLOWLIST_HINT}"));
    };

    let mut problems: Vec<String> = Vec::new();
    for (index, raw_line) in text.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let entry = js::trim(line);
        if entry.is_empty() {
            continue;
        }
        if let Some(problem) = get_ip_entry_problem(entry) {
            problems.push(format!(
                "line {} ({}) {problem}",
                index + 1,
                quote_ip_entry(entry)
            ));
        }
    }

    if problems.is_empty() {
        return None;
    }

    let shown = problems
        .iter()
        .take(IP_ALLOWLIST_MAX_PROBLEMS)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    let more = problems.len().saturating_sub(IP_ALLOWLIST_MAX_PROBLEMS);
    let tail = if more > 0 {
        let phrase = if more == 1 { "line is" } else { "lines are" };
        format!("; and {more} more {phrase} not valid either")
    } else {
        String::new()
    };
    Some(format!("IP Allowlist: {shown}{tail}. {IP_ALLOWLIST_HINT}"))
}

fn assert_may_set_up_target(
    target_type: FormTargetType,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let Some(target_table) = find_pg_table(target_type.target_table_name()) else {
        return Ok(());
    };
    let model = ModelPermissions::for_table(target_table);
    let wrap = |err: DbError| match err {
        DbError::NotAuthorized(msg) => {
            DbError::NotAuthorized(format!("{} {msg}", target_type.permission_prefix()))
        }
        other => other,
    };
    check_table_level_permissions(&model, props, DatabaseRequestType::Create).map_err(wrap)?;
    check_table_level_block_permissions(&model, props, DatabaseRequestType::Create)
        .map_err(wrap)?;
    Ok(())
}

fn read_target_type_for_create(value: Option<&Value>) -> Result<FormTargetType, DbError> {
    match value {
        None | Some(Value::Null) => Ok(FormTargetType::Incident),
        Some(Value::String(s)) => FormTargetType::parse(s)
            .ok_or_else(|| DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string())),
        Some(_) => Err(DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string())),
    }
}

#[async_trait]
impl ModelHooks for FormHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // Never keep a caller-supplied shareKey; `on_create_permitted` stamps a fresh UUIDv4.
        create_by.data.remove("shareKey");

        let target_type = read_target_type_for_create(create_by.data.get("targetType"))?;
        create_by.data.insert(
            "targetType".to_string(),
            Value::String(target_type.as_str().to_string()),
        );

        assert_may_set_up_target(target_type, &create_by.props)?;

        if create_by.data.get("fields").is_none_or(Value::is_null) {
            create_by
                .data
                .insert("fields".to_string(), get_default_form_fields(target_type));
        }

        if let Some(fields) = create_by.data.get("fields") {
            if let Some(problem) = validate_form_fields(fields, target_type) {
                return Err(DbError::BadData(problem));
            }
        }
        if let Some(settings) = create_by.data.get("targetSettings") {
            if let Some(problem) = validate_form_target_settings(settings, target_type) {
                return Err(DbError::BadData(problem));
            }
        }
        if let Some(templates) = create_by.data.get("templates") {
            if let Some(problem) = validate_form_templates(templates) {
                return Err(DbError::BadData(problem));
            }
        }
        if let Some(ip_whitelist) = create_by.data.get("ipWhitelist") {
            if let Some(problem) = validate_form_ip_allowlist(ip_whitelist) {
                return Err(DbError::BadData(problem));
            }
        }

        let project_id = match create_by.props.normalized_tenant_id() {
            Some(id) => Some(id),
            None => {
                relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?
            }
        };
        self.assert_valid_branding_images(
            ctx,
            &mut create_by.data,
            &[BrandingCheckForm {
                project_id,
                logo_file_id: None,
                favicon_file_id: None,
            }],
        )
        .await?;

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        on_create.create_by.data.insert(
            "shareKey".to_string(),
            Value::String(Uuid::new_v4().to_string()),
        );
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(ip_whitelist) = update_by.data.get("ipWhitelist") {
            if let Some(problem) = validate_form_ip_allowlist(ip_whitelist) {
                return Err(DbError::BadData(problem));
            }
        }

        if let Some(share_key) = update_by.data.get("shareKey") {
            assert_valid_share_key(share_key)?;
        }

        let new_target_type = match update_by.data.get("targetType") {
            None => None,
            Some(Value::String(s)) => {
                let parsed = FormTargetType::parse(s)
                    .ok_or_else(|| DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string()))?;
                assert_may_set_up_target(parsed, &update_by.props)?;
                Some(parsed)
            }
            Some(_) => return Err(DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string())),
        };

        if let Some(templates) = update_by.data.get("templates") {
            if let Some(problem) = validate_form_templates(templates) {
                return Err(DbError::BadData(problem));
            }
        }

        let changes_branding = BRANDING_IMAGES.iter().any(|img| {
            update_by.data.contains_key(img.id_column)
                || update_by.data.contains_key(img.relation_column)
        });
        let changes_questions = update_by.data.contains_key("fields");
        let changes_target = new_target_type.is_some();
        let changes_settings = update_by.data.contains_key("targetSettings");
        let changes_templates = update_by.data.contains_key("templates");

        if !changes_branding
            && !changes_questions
            && !changes_target
            && !changes_settings
            && !changes_templates
        {
            return Ok(OnUpdate::new(update_by));
        }

        let mut select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        if changes_branding {
            select.insert("logoFileId".to_string(), Value::Bool(true));
            select.insert("faviconFileId".to_string(), Value::Bool(true));
        }
        if changes_questions || changes_target || changes_settings || changes_templates {
            select.insert("targetType".to_string(), Value::Bool(true));
            select.insert("fields".to_string(), Value::Bool(true));
            select.insert("targetSettings".to_string(), Value::Bool(true));
        }

        let forms = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        if changes_branding {
            let held_to = if update_by.props.is_root || update_by.props.is_master_admin {
                None
            } else {
                update_by.props.normalized_tenant_id()
            };
            let check_forms: Vec<BrandingCheckForm> = forms
                .iter()
                .map(|form| {
                    let form_project_id = form.get("projectId").and_then(relation_id::read);
                    let is_projects_own = held_to.as_deref().is_none_or(|h| {
                        form_project_id
                            .as_deref()
                            .is_some_and(|fp| fp.eq_ignore_ascii_case(h))
                    });
                    BrandingCheckForm {
                        project_id: held_to.clone().or(form_project_id),
                        logo_file_id: if is_projects_own {
                            form.get("logoFileId").and_then(relation_id::read)
                        } else {
                            None
                        },
                        favicon_file_id: if is_projects_own {
                            form.get("faviconFileId").and_then(relation_id::read)
                        } else {
                            None
                        },
                    }
                })
                .collect();
            self.assert_valid_branding_images(ctx, &mut update_by.data, &check_forms)
                .await?;
        }

        if changes_questions || changes_target || changes_settings || changes_templates {
            let empty_array = Value::Array(Vec::new());
            for form in &forms {
                let target_type = new_target_type.unwrap_or_else(|| {
                    form.get("targetType")
                        .and_then(Value::as_str)
                        .and_then(FormTargetType::parse)
                        .unwrap_or(FormTargetType::Incident)
                });

                assert_may_set_up_target(target_type, &update_by.props)?;

                let effective_fields = if changes_questions {
                    match update_by.data.get("fields") {
                        Some(Value::Null) | None => &empty_array,
                        Some(v) => v,
                    }
                } else {
                    form.get("fields").unwrap_or(&empty_array)
                };

                let effective_settings = if changes_settings {
                    update_by.data.get("targetSettings")
                } else {
                    form.get("targetSettings")
                };

                if changes_questions || changes_target {
                    if let Some(problem) = validate_form_fields(effective_fields, target_type) {
                        return Err(DbError::BadData(problem));
                    }
                }

                if changes_settings || changes_target {
                    if let Some(settings) = effective_settings {
                        if let Some(problem) = validate_form_target_settings(settings, target_type)
                        {
                            return Err(DbError::BadData(problem));
                        }
                    }
                }
            }
        }

        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn default_fields_are_valid_for_every_target_type() -> TestResult {
        for target in [
            FormTargetType::Incident,
            FormTargetType::Alert,
            FormTargetType::ScheduledMaintenance,
        ] {
            let fields = get_default_form_fields(target);
            assert_eq!(validate_form_fields(&fields, target), None);
            let arr = fields.as_array().ok_or("default fields array")?;
            let expected_len = match target {
                FormTargetType::ScheduledMaintenance => 6,
                FormTargetType::Incident | FormTargetType::Alert => 4,
            };
            assert_eq!(arr.len(), expected_len);
        }
        Ok(())
    }

    #[test]
    fn duplicate_target_field_and_missing_required_fields_are_refused() {
        let duplicate_titles = json!([
            {
                "id": "title_1",
                "source": "TargetField",
                "targetField": "title",
                "label": "Title",
                "isRequired": true,
            },
            {
                "id": "again",
                "source": "TargetField",
                "targetField": "title",
                "label": "Title",
                "isRequired": true,
            }
        ]);
        let problem = validate_form_fields(&duplicate_titles, FormTargetType::Incident);
        assert!(problem
            .as_deref()
            .is_some_and(|m| m.contains("asks for a field another question already asks")));

        // ScheduledMaintenance requires startsAt and endsAt.
        let missing_dates = json!([
            {
                "id": "title_1",
                "source": "TargetField",
                "targetField": "title",
                "label": "Title",
                "isRequired": true,
            }
        ]);
        let maint_problem =
            validate_form_fields(&missing_dates, FormTargetType::ScheduledMaintenance);
        assert!(maint_problem
            .as_deref()
            .is_some_and(|m| m.contains("Starts At") && m.contains("Ends At")));
    }

    #[test]
    fn ip_allowlist_and_target_settings_and_templates_validation() {
        assert_eq!(
            validate_form_ip_allowlist(&json!("10.0.0.0/8\n203.0.113.7\n2001:db8::1\n")),
            None
        );
        assert!(validate_form_ip_allowlist(&json!("::ffff:203.0.113.7"))
            .as_deref()
            .is_some_and(|m| m.contains("203.0.113.7")));
        assert!(validate_form_ip_allowlist(&json!("0.0.0.0/0"))
            .as_deref()
            .is_some_and(|m| m.contains("/0 range")));
        assert!(validate_form_ip_allowlist(&json!("2001:db8::/32"))
            .as_deref()
            .is_some_and(|m| m.contains("IPv6 range")));

        let valid_settings = json!({
            "incidentSeverityId": Uuid::new_v4().to_string(),
            "labelIds": [Uuid::new_v4().to_string()],
            "webhookUrl": "https://example.com/hook",
        });
        assert_eq!(
            validate_form_target_settings(&valid_settings, FormTargetType::Incident),
            None
        );
        assert!(validate_form_target_settings(
            &json!({ "unknownKey": "x" }),
            FormTargetType::Incident
        )
        .is_some());
        assert!(validate_form_target_settings(
            &json!({ "webhookUrl": "ftp://example.com" }),
            FormTargetType::Incident
        )
        .is_some());

        let dup_defaults = json!([
            { "id": "tpl_1", "name": "Outage", "isDefault": true, "answers": {} },
            { "id": "tpl_2", "name": "Degraded", "isDefault": true, "answers": {} }
        ]);
        assert!(validate_form_templates(&dup_defaults)
            .as_deref()
            .is_some_and(|m| m.contains("Only one template can be the default.")));

        assert!(assert_valid_share_key(&json!(Uuid::new_v4().to_string())).is_ok());
        assert!(assert_valid_share_key(&json!("not-a-uuid")).is_err());
        assert!(assert_valid_share_key(&Value::Null).is_err());
    }

    #[test]
    fn exhaustive_form_fields_visibility_settings_templates_and_ip_errors() {
        // Non-array / >50 fields / non-object / duplicate ID / bad ID / bad source
        assert!(validate_form_fields(&json!("bad"), FormTargetType::Incident).is_some());
        let too_many: Vec<Value> = (0..51).map(|i| json!({ "id": format!("q{i}") })).collect();
        assert!(validate_form_fields(&Value::Array(too_many), FormTargetType::Incident).is_some());

        let long_label = "a".repeat(FORM_FIELD_LABEL_MAX_LENGTH + 1);
        let long_help = "h".repeat(FORM_FIELD_HELP_TEXT_MAX_LENGTH + 1);
        let long_opt = "o".repeat(FORM_QUESTION_OPTION_MAX_LENGTH + 1);
        let many_opts = (0..101)
            .map(|i| format!("opt{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let cid = Uuid::new_v4().to_string();

        let bad_fields = json!([
            "not-an-object",
            { "id": "-bad!", "source": "BadSource", "label": "X" },
            { "id": "q1", "source": "Question", "label": "", "helpText": 123, "isRequired": "yes", "isHidden": "no", "type": "BadType" },
            { "id": "q1", "source": "Question", "label": long_label, "helpText": long_help, "isRequired": true, "isHidden": true, "type": "Dropdown", "dropdownOptions": 42 },
            { "id": "q2", "source": "Question", "label": "Empty Drop", "type": "Dropdown", "dropdownOptions": "" },
            { "id": "q3", "source": "Question", "label": "Many Drop", "type": "MultiSelectDropdown", "dropdownOptions": many_opts },
            { "id": "q4", "source": "Question", "label": "Dup Opt", "type": "Dropdown", "dropdownOptions": format!("{long_opt}\ndup\ndup") },
            { "id": "q5", "source": "Question", "label": "Structured", "type": "Dropdown", "dropdownOptions": "[{\"value\":\"Alpha\",\"color\":\"#fff\"},\"Beta\",{\"label\":\"Gamma\"},123]" },
            { "id": "q6", "source": "TargetField", "label": "BadTF", "targetField": "doesNotExist" },
            { "id": "q7", "source": "TargetField", "label": "NonChoiceAllowed", "targetField": "title", "allowedOptionIds": [cid], "isRequired": false, "visibleWhen": { "fieldId": "q5", "operator": "equals", "value": "Alpha" } },
            { "id": "q8", "source": "TargetField", "label": "BadAllowedType", "targetField": "incidentSeverityId", "allowedOptionIds": "not-arr" },
            { "id": "q9", "source": "TargetField", "label": "BadAllowedUuid", "targetField": "monitorIds", "allowedOptionIds": ["not-uuid"] },
            { "id": "q10", "source": "TargetField", "label": "EmptyMustChoose", "targetField": "monitorIds", "allowedOptionIds": [] },
            { "id": "q11", "source": "TargetCustomField", "label": "BadCF", "customFieldId": "bad" },
            { "id": "q12", "source": "TargetCustomField", "label": "CF1", "customFieldId": cid },
            { "id": "q13", "source": "TargetCustomField", "label": "CF2", "customFieldId": cid },
            { "id": "q14", "source": "Submitter", "label": "BadSub", "submitterField": "Phone" },
            { "id": "q15", "source": "Submitter", "label": "Sub1", "submitterField": "Email" },
            { "id": "q16", "source": "Submitter", "label": "Sub2", "submitterField": "Email" },
            { "id": "q17", "source": "Question", "label": "Vis1", "type": "Text", "visibleWhen": "bad" },
            { "id": "q18", "source": "Question", "label": "Vis2", "type": "Text", "visibleWhen": { "fieldId": "q18", "operator": "bad-op", "value": 99 } },
            { "id": "q19", "source": "Question", "label": "Vis3", "type": "Text", "visibleWhen": { "fieldId": "missing", "operator": "is-empty" } }
        ]);
        let msg = validate_form_fields(&bad_fields, FormTargetType::Incident);
        assert!(msg.as_deref().is_some_and(|m| m.contains("more problem")));

        // Target-required hidden & conditional checks on ScheduledMaintenance
        let hidden_starts = json!([
            { "id": "t", "source": "TargetField", "targetField": "title", "label": "Title", "isRequired": true },
            { "id": "s", "source": "TargetField", "targetField": "startsAt", "label": "Starts", "isRequired": true, "isHidden": true },
            { "id": "e", "source": "TargetField", "targetField": "endsAt", "label": "Ends", "isRequired": false }
        ]);
        let hm = validate_form_fields(&hidden_starts, FormTargetType::ScheduledMaintenance);
        assert!(hm
            .as_deref()
            .is_some_and(|m| m.contains("cannot be hidden") && m.contains("must be required")));

        // Target settings: Title, Id, Ids (>100 & invalid), Boolean, Url (too long, invalid, non-string)
        let too_many_ids: Vec<Value> = (0..101)
            .map(|_| json!(Uuid::new_v4().to_string()))
            .collect();
        let long_url = format!("https://example.com/{}", "a".repeat(WEBHOOK_URL_MAX_LENGTH));
        assert!(validate_form_target_settings(&json!("not-obj"), FormTargetType::Alert).is_some());
        let bad_settings = json!({
            "titlePrefix": 123,
            "alertSeverityId": "not-uuid",
            "labelIds": too_many_ids,
            "monitorIds": ["bad-uuid"],
            "webhookUrl": long_url
        });
        assert!(validate_form_target_settings(&bad_settings, FormTargetType::Alert).is_some());
        let bad_settings2 = json!({
            "titlePrefix": "x".repeat(120),
            "shouldStatusPageSubscribersBeNotifiedOnEventCreated": "yes",
            "webhookUrl": "https://[::1"
        });
        assert!(validate_form_target_settings(
            &bad_settings2,
            FormTargetType::ScheduledMaintenance
        )
        .is_some());
        assert!(validate_form_target_settings(
            &json!({ "webhookUrl": 99, "labelIds": "bad" }),
            FormTargetType::Incident
        )
        .is_some());

        // Templates validation: non-array, >50, non-obj, bad id/dup id, bad name/long/dup, bad isDefault, bad fieldSettings, bad answers
        assert!(validate_form_templates(&json!("bad")).is_some());
        let too_many_t: Vec<Value> = (0..51)
            .map(|i| json!({ "id": format!("t{i}"), "name": format!("N{i}") }))
            .collect();
        assert!(validate_form_templates(&Value::Array(too_many_t)).is_some());
        let mut big_fs = Map::new();
        for i in 0..51 {
            big_fs.insert(format!("f{i}"), json!("Required"));
        }
        let bad_tpls = json!([
            "not-obj",
            { "id": "-bad", "name": "", "isDefault": "yes", "fieldSettings": "bad", "answers": "bad" },
            { "id": "t1", "name": "a".repeat(101), "fieldSettings": Value::Object(big_fs.clone()), "answers": Value::Object(big_fs) },
            { "id": "t1", "name": "Ok", "fieldSettings": { "-bad": "Required" }, "answers": { "-bad": "v" } },
            { "id": "t2", "name": "ok", "fieldSettings": { "f1": "InvalidMode" }, "answers": { "f1": { "nested": 1 } } },
            { "id": "t3", "name": "Good", "fieldSettings": { "f1": "Optional" }, "answers": { "f1": ["a", "b"], "f2": 12, "f3": true } }
        ]);
        assert!(validate_form_templates(&bad_tpls).is_some());

        // IP allowlist: non-string, >5 problems, long entry quoting
        assert!(validate_form_ip_allowlist(&json!(123)).is_some());
        let long_ip = "x".repeat(90);
        let many_bad_ips = format!("bad1\nbad2\nbad3\nbad4\nbad5\n{long_ip}\nbad7");
        assert!(validate_form_ip_allowlist(&json!(many_bad_ips))
            .as_deref()
            .is_some_and(|m| m.contains("more lines are")));

        // FormTargetType permission prefixes & assert_may_set_up_target non-root refusal
        let non_root = InteractionProps::default();
        for target in [
            FormTargetType::Incident,
            FormTargetType::Alert,
            FormTargetType::ScheduledMaintenance,
        ] {
            let err = assert_may_set_up_target(target, &non_root);
            assert!(err.is_err());
        }
        assert_eq!(FormTargetType::parse("Unknown"), None);
    }
}
