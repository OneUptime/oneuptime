//! Legacy-parity public form schema builder, answer validator, submission note
//! formatter, and PostgreSQL target creation (`FormPublic`, `FormField`,
//! `FormTemplate`, `FormBranding`, `FormTargetCatalog`, `FormRecordOptions`,
//! `IncidentFormTarget`, `ScheduledMaintenanceFormTarget`, `AlertFormTarget`,
//! `FormSubmissionAnswer`, and `FormSubmissionNote`).

use crate::pg_store::{failed, id_of, id_text, SYSTEM_ACTOR};
use crate::state::FormRecord;
use crate::PlatformError;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chrono::{DateTime, NaiveDate, Utc};
use ou_db_pg::Slug;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Exact 400 error when a submission is not JSON or lacks `"data"` (`FORM_SUBMISSION_BODY_MESSAGE`).
pub const FORM_SUBMISSION_BODY_MESSAGE: &str =
    "The request must be a JSON object holding the form's answers in \"data\".";

/// Exact 400 error when `captchaToken` is not a string.
pub const FORM_CAPTCHA_TOKEN_MESSAGE: &str = "The verification token must be text.";

/// Exact 400 error when `captchaToken` exceeds its max length.
pub const FORM_CAPTCHA_TOKEN_TOO_LONG_MESSAGE: &str = "The verification token is too long.";

/// Maximum length of a captcha token (`FORM_CAPTCHA_TOKEN_MAX_LENGTH`).
pub const FORM_CAPTCHA_TOKEN_MAX_LENGTH: usize = 8192;

/// Exact 400 error when an Incident form cannot resolve any severity.
pub const FORM_NO_SEVERITY_MESSAGE: &str =
    "This form cannot create an incident because it has no severity. Please let the team that shared it know.";

/// Exact 400 error when an Alert form cannot resolve any severity.
pub const FORM_NO_ALERT_SEVERITY_MESSAGE: &str =
    "This form cannot create an alert because it has no severity. Please let the team that shared it know.";

/// Default text answer cap (`FORM_TEXT_ANSWER_MAX_LENGTH`).
pub const FORM_TEXT_ANSWER_MAX_LENGTH: usize = 10_000;

/// Maximum description length (`FORM_DESCRIPTION_MAX_LENGTH`).
pub const FORM_DESCRIPTION_MAX_LENGTH: usize = 20_000;

/// Maximum Incident title length (`FORM_INCIDENT_TITLE_MAX_LENGTH`).
pub const FORM_INCIDENT_TITLE_MAX_LENGTH: usize = 500;

/// Maximum Alert title length (`FORM_ALERT_TITLE_MAX_LENGTH`).
pub const FORM_ALERT_TITLE_MAX_LENGTH: usize = 500;

/// Maximum Scheduled Maintenance title length (`FORM_SCHEDULED_MAINTENANCE_TITLE_MAX_LENGTH`).
pub const FORM_SCHEDULED_MAINTENANCE_TITLE_MAX_LENGTH: usize = 100;

/// Maximum submitter name length (`FORM_SUBMITTER_NAME_MAX_LENGTH`).
pub const FORM_SUBMITTER_NAME_MAX_LENGTH: usize = 100;

/// Maximum submitter email length (`FORM_SUBMITTER_EMAIL_MAX_LENGTH`).
pub const FORM_SUBMITTER_EMAIL_MAX_LENGTH: usize = 100;

/// Maximum choices in a multi-select answer (`FORM_MULTI_SELECT_MAX_CHOICES`).
const FORM_MULTI_SELECT_MAX_CHOICES: usize = 50;

/// Maximum logo file size in bytes (`FORM_LOGO_MAX_BYTES`).
const FORM_LOGO_MAX_BYTES: usize = 512 * 1024;

/// Maximum favicon file size in bytes (`FORM_FAVICON_MAX_BYTES`).
const FORM_FAVICON_MAX_BYTES: usize = 128 * 1024;

/// Maximum file attachment size in bytes (`FORM_FILE_MAX_SIZE_IN_BYTES`).
const FORM_FILE_MAX_SIZE_IN_BYTES: usize = 10 * 1024 * 1024;

/// Maximum files on a `MultipleFiles` question (`FORM_FILE_QUESTION_MAX_FILES`).
const FORM_FILE_QUESTION_MAX_FILES: usize = 5;

/// Maximum total files in one submission (`FORM_SUBMISSION_MAX_FILES`).
const FORM_SUBMISSION_MAX_FILES: usize = 10;

/// Maximum total file bytes in one submission (`FORM_SUBMISSION_FILES_MAX_TOTAL_SIZE_IN_BYTES`).
const FORM_SUBMISSION_FILES_MAX_TOTAL_SIZE_IN_BYTES: usize = 20 * 1024 * 1024;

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
    "image/vnd.microsoft.icon",
];

const CUSTOM_FIELD_FILE_MIME_TYPES: &[&str] = &[
    "application/pdf",
    "application/msword",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.ms-excel",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.oasis.opendocument.text",
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.oasis.opendocument.presentation",
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "text/plain",
    "text/csv",
    "application/json",
    "application/zip",
    "application/vnd.tcpdump.pcap",
    "application/octet-stream",
];

/// What kind of record a form creates (`FormTargetType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormTargetType {
    /// Creates an `Incident`.
    Incident,
    /// Creates a `ScheduledMaintenance`.
    ScheduledMaintenance,
    /// Creates an `Alert`.
    Alert,
}

impl FormTargetType {
    /// Parses a stored `Form.targetType` string, defaulting to `Incident`.
    pub fn from_stored(raw: &str) -> Self {
        match raw.trim() {
            "ScheduledMaintenance" => Self::ScheduledMaintenance,
            "Alert" => Self::Alert,
            _ => Self::Incident,
        }
    }

    /// Canonical DB string value (`FormSubmission.targetType`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
            Self::Alert => "Alert",
        }
    }
}

/// Record source for a target choice field (`FormTargetOptionsSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FormTargetOptionsSource {
    /// `IncidentSeverity` rows.
    IncidentSeverity,
    /// `AlertSeverity` rows.
    AlertSeverity,
    /// `Monitor` rows.
    Monitor,
    /// `Label` rows.
    Label,
    /// `StatusPage` rows.
    StatusPage,
}

/// Built-in target field metadata (`FormTargetFieldDefinition`).
#[derive(Debug, Clone, Copy)]
pub struct FormTargetFieldDef {
    /// Property key (`title`, `description`, `incidentSeverityId`, etc.).
    pub key: &'static str,
    /// Public field type (`Text`, `Markdown`, `Dropdown`, `MultiSelectDropdown`, `DateTime`).
    pub input_type: &'static str,
    /// Optional text length limit.
    pub max_length: Option<usize>,
    /// Optional project record option source.
    pub options_source: Option<FormTargetOptionsSource>,
    /// Whether the admin must explicitly pick `allowedOptionIds`.
    pub must_choose_options: bool,
    /// Whether the target record cannot be created without this field.
    pub is_required_by_target: bool,
    /// Whether target settings can supply a default value.
    pub has_default: bool,
}

const INCIDENT_TARGET_FIELDS: &[FormTargetFieldDef] = &[
    FormTargetFieldDef {
        key: "title",
        input_type: "Text",
        max_length: Some(FORM_INCIDENT_TITLE_MAX_LENGTH),
        options_source: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "description",
        input_type: "Markdown",
        max_length: Some(FORM_DESCRIPTION_MAX_LENGTH),
        options_source: None,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
    FormTargetFieldDef {
        key: "incidentSeverityId",
        input_type: "Dropdown",
        max_length: None,
        options_source: Some(FormTargetOptionsSource::IncidentSeverity),
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "monitors",
        input_type: "MultiSelectDropdown",
        max_length: None,
        options_source: Some(FormTargetOptionsSource::Monitor),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "labels",
        input_type: "MultiSelectDropdown",
        max_length: None,
        options_source: Some(FormTargetOptionsSource::Label),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "impactStartedAt",
        input_type: "DateTime",
        max_length: None,
        options_source: None,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
];

const ALERT_TARGET_FIELDS: &[FormTargetFieldDef] = &[
    FormTargetFieldDef {
        key: "title",
        input_type: "Text",
        max_length: Some(FORM_ALERT_TITLE_MAX_LENGTH),
        options_source: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "description",
        input_type: "Markdown",
        max_length: Some(FORM_DESCRIPTION_MAX_LENGTH),
        options_source: None,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
    FormTargetFieldDef {
        key: "alertSeverityId",
        input_type: "Dropdown",
        max_length: None,
        options_source: Some(FormTargetOptionsSource::AlertSeverity),
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "monitor",
        input_type: "Dropdown",
        max_length: None,
        options_source: Some(FormTargetOptionsSource::Monitor),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "labels",
        input_type: "MultiSelectDropdown",
        max_length: None,
        options_source: Some(FormTargetOptionsSource::Label),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "impactStartedAt",
        input_type: "DateTime",
        max_length: None,
        options_source: None,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
];

const SCHEDULED_MAINTENANCE_TARGET_FIELDS: &[FormTargetFieldDef] = &[
    FormTargetFieldDef {
        key: "title",
        input_type: "Text",
        max_length: Some(FORM_SCHEDULED_MAINTENANCE_TITLE_MAX_LENGTH),
        options_source: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "description",
        input_type: "Markdown",
        max_length: Some(FORM_DESCRIPTION_MAX_LENGTH),
        options_source: None,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
    FormTargetFieldDef {
        key: "startsAt",
        input_type: "DateTime",
        max_length: None,
        options_source: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: false,
    },
    FormTargetFieldDef {
        key: "endsAt",
        input_type: "DateTime",
        max_length: None,
        options_source: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: false,
    },
    FormTargetFieldDef {
        key: "monitors",
        input_type: "MultiSelectDropdown",
        max_length: None,
        options_source: Some(FormTargetOptionsSource::Monitor),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "statusPages",
        input_type: "MultiSelectDropdown",
        max_length: None,
        options_source: Some(FormTargetOptionsSource::StatusPage),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    FormTargetFieldDef {
        key: "labels",
        input_type: "MultiSelectDropdown",
        max_length: None,
        options_source: Some(FormTargetOptionsSource::Label),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
];

/// Looks up a target field definition in `FormTargetCatalog`.
pub fn get_form_target_field(
    target_type: FormTargetType,
    key: &str,
) -> Option<&'static FormTargetFieldDef> {
    let list = match target_type {
        FormTargetType::Incident => INCIDENT_TARGET_FIELDS,
        FormTargetType::Alert => ALERT_TARGET_FIELDS,
        FormTargetType::ScheduledMaintenance => SCHEDULED_MAINTENANCE_TARGET_FIELDS,
    };
    list.iter().find(|def| def.key == key)
}

/// Source kind of a configured form question (`FormFieldSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFieldSource {
    /// Form's own question (recorded on submission + private note).
    Question,
    /// Built-in field of the created record.
    TargetField,
    /// Custom field of the created record.
    TargetCustomField,
    /// Submitter name or email.
    Submitter,
}

/// Submitter detail kind (`FormSubmitterField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormSubmitterField {
    /// Submitter display name.
    Name,
    /// Submitter email address.
    Email,
}

/// Conditional visibility condition on a form field (`FormFieldVisibilityCondition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFieldVisibilityCondition {
    /// Controlling field id.
    pub field_id: String,
    /// Operator (`equals`, `not-equals`, `is-not-empty`, `is-empty`).
    pub operator: String,
    /// Optional comparison value.
    pub value: Option<String>,
}

/// Parsed stored form question (`FormField`).
#[derive(Debug, Clone)]
pub struct ParsedFormField {
    /// Unique question ID (`^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$`).
    pub id: String,
    /// Source category.
    pub source: FormFieldSource,
    /// Public question label.
    pub label: String,
    /// Optional help text shown beneath the input.
    pub help_text: Option<String>,
    /// Whether the form requires an answer.
    pub is_required: bool,
    /// Whether the form hides this question unless a template asks it.
    pub is_hidden: bool,
    /// Optional conditional visibility rule.
    pub visible_when: Option<FormFieldVisibilityCondition>,
    /// Question type (`Question` only).
    pub field_type: Option<String>,
    /// Serialized dropdown options (`Question` only).
    pub dropdown_options: Option<String>,
    /// Target field key (`TargetField` only).
    pub target_field: Option<String>,
    /// Allowed option UUIDs (`TargetField` only).
    pub allowed_option_ids: Vec<String>,
    /// Custom field UUID (`TargetCustomField` only).
    pub custom_field_id: Option<String>,
    /// Submitter field kind (`Submitter` only).
    pub submitter_field: Option<FormSubmitterField>,
}

/// Project custom field metadata loaded for `TargetCustomField` questions.
#[derive(Debug, Clone)]
pub struct FormCustomFieldDef {
    /// Custom field UUID (lowercase).
    pub id: String,
    /// Custom field name (key stored in `customFields` JSONB).
    pub name: String,
    /// `customFieldType` string (`Text`, `Dropdown`, `Number`, etc.).
    pub custom_field_type: Option<String>,
    /// Serialized `dropdownOptions`.
    pub dropdown_options: Option<String>,
}

/// Project record option loaded for `TargetField` choice questions (`FormRecordOption`).
#[derive(Debug, Clone)]
pub struct FormRecordOption {
    /// Record UUID (lowercase).
    pub id: String,
    /// Record display name.
    pub name: String,
    /// Optional hex color.
    pub color: Option<String>,
}

/// Option served on a public choice field (`PublicFormFieldOption`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicFormFieldOption {
    /// Option value sent back on submit.
    pub value: String,
    /// Option display label.
    pub label: String,
    /// Optional color hex string.
    pub color: Option<String>,
}

/// One question exposed on `PublicForm.fields` (`PublicFormField`).
#[derive(Debug, Clone)]
pub struct PublicFormField {
    /// Question ID.
    pub id: String,
    /// Question label.
    pub label: String,
    /// Public input type (`Text`, `LongText`, `Markdown`, `Number`, `Boolean`,
    /// `Date`, `DateTime`, `Dropdown`, `MultiSelectDropdown`, `Email`, `File`, `MultipleFiles`).
    pub field_type: String,
    /// Whether an answer is required.
    pub is_required: bool,
    /// Optional help text.
    pub help_text: Option<String>,
    /// Optional choices for Dropdown / MultiSelectDropdown.
    pub options: Option<Vec<PublicFormFieldOption>>,
    /// Optional text length limit.
    pub max_length: Option<usize>,
    /// Whether this field has file-upload limits attached.
    pub is_file_field: bool,
    /// Optional pre-selected default value (lowercase UUID for target dropdowns).
    pub default_value: Option<String>,
    /// Present and `true` only when the form hides this question (and a template asks it).
    pub is_hidden: bool,
    /// Optional conditional visibility rule.
    pub visible_when: Option<FormFieldVisibilityCondition>,
}

impl PublicFormField {
    /// Serializes strictly the public properties of `PublicFormField` (never internal bindings).
    pub fn to_public_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::String(self.id.clone()));
        obj.insert("label".to_string(), Value::String(self.label.clone()));
        obj.insert("type".to_string(), Value::String(self.field_type.clone()));
        obj.insert("isRequired".to_string(), Value::Bool(self.is_required));
        if let Some(help) = &self.help_text {
            obj.insert("helpText".to_string(), Value::String(help.clone()));
        }
        if let Some(opts) = &self.options {
            let arr: Vec<Value> = opts
                .iter()
                .map(|o| {
                    let mut m = Map::new();
                    m.insert("value".to_string(), Value::String(o.value.clone()));
                    m.insert("label".to_string(), Value::String(o.label.clone()));
                    if let Some(color) = &o.color {
                        m.insert("color".to_string(), Value::String(color.clone()));
                    }
                    Value::Object(m)
                })
                .collect();
            obj.insert("options".to_string(), Value::Array(arr));
        }
        if let Some(max_len) = self.max_length {
            obj.insert("maxLength".to_string(), json!(max_len));
        }
        if self.is_file_field {
            obj.insert("fileTypes".to_string(), json!(CUSTOM_FIELD_FILE_MIME_TYPES));
            obj.insert(
                "maxFileSizeInBytes".to_string(),
                json!(FORM_FILE_MAX_SIZE_IN_BYTES),
            );
            if self.field_type == "MultipleFiles" {
                obj.insert("maxFiles".to_string(), json!(FORM_FILE_QUESTION_MAX_FILES));
            }
        }
        if let Some(def) = &self.default_value {
            obj.insert("defaultValue".to_string(), Value::String(def.clone()));
        }
        if self.is_hidden {
            obj.insert("isHidden".to_string(), Value::Bool(true));
        }
        if let Some(vw) = &self.visible_when {
            let mut m = Map::new();
            m.insert("fieldId".to_string(), Value::String(vw.field_id.clone()));
            m.insert("operator".to_string(), Value::String(vw.operator.clone()));
            if let Some(val) = &vw.value {
                m.insert("value".to_string(), Value::String(val.clone()));
            }
            obj.insert("visibleWhen".to_string(), Value::Object(m));
        }
        Value::Object(obj)
    }
}

/// Server-side mapping from a question ID to where its answer goes (`FormFieldBinding`).
#[derive(Debug, Clone)]
pub enum FormFieldBinding {
    /// Form's own question.
    Question {
        /// Question label.
        label: String,
        /// Question type.
        field_type: String,
    },
    /// Built-in target field.
    TargetField {
        /// Question label.
        label: String,
        /// Target field definition.
        definition: &'static FormTargetFieldDef,
    },
    /// Target custom field.
    TargetCustomField {
        /// Question label.
        label: String,
        /// Custom field name (key in `customFields`).
        custom_field_name: String,
        /// Custom field type.
        custom_field_type: String,
    },
    /// Submitter contact field.
    Submitter {
        /// Question label.
        label: String,
        /// Name or Email.
        submitter_field: FormSubmitterField,
    },
}

/// Parsed stored form template (`FormTemplate`).
#[derive(Debug, Clone)]
pub struct ParsedFormTemplate {
    /// Template ID.
    pub id: String,
    /// Template display name.
    pub name: String,
    /// Whether this is the default template.
    pub is_default: bool,
    /// Stored prefill answers (`fieldId -> value`).
    pub answers: Map<String, Value>,
    /// Stored per-field settings (`fieldId -> "Required" | "Optional" | "Hidden"`).
    pub field_settings: BTreeMap<String, String>,
}

/// Public form template served to the browser (`PublicFormTemplate`).
#[derive(Debug, Clone)]
pub struct PublicFormTemplate {
    /// Template ID.
    pub id: String,
    /// Template display name.
    pub name: String,
    /// Whether this template is the default.
    pub is_default: bool,
    /// Answers ONLY for questions this template asks (never hidden-question answers).
    pub answers: Map<String, Value>,
    /// Per-field settings ONLY for page fields (never locked target fields).
    pub field_settings: BTreeMap<String, String>,
}

impl PublicFormTemplate {
    fn to_public_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::String(self.id.clone()));
        obj.insert("name".to_string(), Value::String(self.name.clone()));
        obj.insert("answers".to_string(), Value::Object(self.answers.clone()));
        if !self.field_settings.is_empty() {
            let mut fs = Map::new();
            for (k, v) in &self.field_settings {
                fs.insert(k.clone(), Value::String(v.clone()));
            }
            obj.insert("fieldSettings".to_string(), Value::Object(fs));
        }
        if self.is_default {
            obj.insert("isDefault".to_string(), Value::Bool(true));
        }
        Value::Object(obj)
    }
}

/// Complete built public form + internal server bindings (`BuiltPublicForm`).
#[derive(Debug, Clone)]
pub struct BuiltPublicForm {
    /// Public JSON payload ready to return from `GET /form/public/{shareKey}`.
    pub public_json: Value,
    /// Public page fields (visible on form or asked by a template).
    pub public_fields: Vec<PublicFormField>,
    /// Every usable field on the form (including hidden ones).
    pub all_fields: Vec<PublicFormField>,
    /// Locked target field IDs (`isRequiredByTarget && !hasDefault`).
    pub locked_field_ids: HashSet<String>,
    /// Server-side answer bindings keyed by field ID.
    pub bindings: HashMap<String, FormFieldBinding>,
    /// Parsed stored templates.
    pub stored_templates: Vec<ParsedFormTemplate>,
    /// Sanitized public templates.
    pub public_templates: Vec<PublicFormTemplate>,
}

/// External project data loaded to build a public form.
#[derive(Debug, Clone, Default)]
pub struct FormBuildInputs {
    /// Custom field definitions for the form's target type.
    pub custom_fields: Vec<FormCustomFieldDef>,
    /// Record options loaded per `FormTargetOptionsSource`.
    pub record_options: HashMap<FormTargetOptionsSource, Vec<FormRecordOption>>,
    /// Default option values keyed by target field key (`incidentSeverityId`, `alertSeverityId`).
    pub default_option_values: HashMap<String, String>,
}

fn is_valid_form_field_id(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
}

fn is_valid_uuid_str(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() == 36
        && trimmed
            .char_indices()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) == (c == '-'))
        && Uuid::parse_str(trimmed).is_ok()
}

fn normalize_field_type(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("LongText") | Some("Long text") => "LongText",
        Some("Markdown") => "Markdown",
        Some("Number") => "Number",
        Some("Dropdown") => "Dropdown",
        Some("MultiSelectDropdown") | Some("Multi-select dropdown") => "MultiSelectDropdown",
        Some("Boolean") | Some("Yes/No") => "Boolean",
        Some("Date") => "Date",
        Some("DateTime") | Some("Date and time") => "DateTime",
        Some("File") => "File",
        Some("MultipleFiles") | Some("Multiple files") => "MultipleFiles",
        _ => "Text",
    }
}

fn is_choice_type(field_type: &str) -> bool {
    matches!(field_type, "Dropdown" | "MultiSelectDropdown")
}

fn is_text_type(field_type: &str) -> bool {
    matches!(field_type, "Text" | "LongText" | "Markdown")
}

fn is_file_type(field_type: &str) -> bool {
    matches!(field_type, "File" | "MultipleFiles")
}

/// Parses `Form.fields` JSON array into valid `ParsedFormField` items (`readFormFields`).
pub fn read_form_fields(raw_fields: &[Value]) -> Vec<ParsedFormField> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for entry in raw_fields {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if !is_valid_form_field_id(id) || !seen.insert(id.to_string()) {
            continue;
        }
        let Some(source_str) = obj.get("source").and_then(Value::as_str) else {
            continue;
        };
        let source = match source_str {
            "Question" => FormFieldSource::Question,
            "TargetField" => FormFieldSource::TargetField,
            "TargetCustomField" => FormFieldSource::TargetCustomField,
            "Submitter" => FormFieldSource::Submitter,
            _ => continue,
        };
        let Some(label) = obj
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 200)
        else {
            continue;
        };

        let help_text = obj
            .get("helpText")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(1000).collect::<String>());

        let is_hidden = obj
            .get("isHidden")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let is_required = if is_hidden {
            false
        } else {
            obj.get("isRequired")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };

        let visible_when = obj
            .get("visibleWhen")
            .and_then(Value::as_object)
            .and_then(|vw| {
                let fid = vw.get("fieldId").and_then(Value::as_str)?.trim();
                let op = vw.get("operator").and_then(Value::as_str)?.trim();
                if !is_valid_form_field_id(fid)
                    || !matches!(op, "equals" | "not-equals" | "is-not-empty" | "is-empty")
                {
                    return None;
                }
                let val = vw
                    .get("value")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                Some(FormFieldVisibilityCondition {
                    field_id: fid.to_string(),
                    operator: op.to_string(),
                    value: val,
                })
            });

        let field_type = obj.get("type").and_then(Value::as_str).map(String::from);
        let dropdown_options = obj
            .get("dropdownOptions")
            .and_then(Value::as_str)
            .map(String::from);
        let target_field = obj
            .get("targetField")
            .and_then(Value::as_str)
            .map(String::from);

        let mut allowed_option_ids = Vec::new();
        if let Some(arr) = obj.get("allowedOptionIds").and_then(Value::as_array) {
            let mut seen_opt = HashSet::new();
            for item in arr {
                if let Some(s) = item.as_str().map(str::trim) {
                    if is_valid_uuid_str(s) {
                        let lower = s.to_ascii_lowercase();
                        if seen_opt.insert(lower.clone()) {
                            allowed_option_ids.push(lower);
                        }
                    }
                }
            }
        }

        let custom_field_id = obj
            .get("customFieldId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| is_valid_uuid_str(s))
            .map(|s| s.to_ascii_lowercase());

        let submitter_field = obj
            .get("submitterField")
            .and_then(Value::as_str)
            .map(|s| match s {
                "Email" => FormSubmitterField::Email,
                _ => FormSubmitterField::Name,
            });

        out.push(ParsedFormField {
            id: id.to_string(),
            source,
            label: label.to_string(),
            help_text,
            is_required,
            is_hidden,
            visible_when,
            field_type,
            dropdown_options,
            target_field,
            allowed_option_ids,
            custom_field_id,
            submitter_field,
        });
    }
    out
}

/// Parses `Form.templates` JSON into valid `ParsedFormTemplate` entries (`readFormTemplates`).
pub fn read_form_templates(raw: Option<&Value>) -> Vec<ParsedFormTemplate> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut has_default = false;

    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if !is_valid_form_field_id(id) || !seen.insert(id.to_string()) {
            continue;
        }
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let is_default_raw = obj
            .get("isDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let is_default = if is_default_raw && !has_default {
            has_default = true;
            true
        } else {
            false
        };
        let answers = obj
            .get("answers")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut field_settings = BTreeMap::new();
        if let Some(fs_obj) = obj.get("fieldSettings").and_then(Value::as_object) {
            for (k, v) in fs_obj {
                if let Some(setting) = v.as_str() {
                    if matches!(setting, "Required" | "Optional" | "Hidden") {
                        field_settings.insert(k.clone(), setting.to_string());
                    }
                }
            }
        }
        out.push(ParsedFormTemplate {
            id: id.to_string(),
            name: name.to_string(),
            is_default,
            answers,
            field_settings,
        });
    }
    out
}

/// Parses serialized custom-field dropdown options (`parseCustomFieldDropdownOptions`):
/// supports both JSON colored option arrays `[{"label": "...", "color": "..."}]`
/// and newline-separated text lines.
pub fn parse_dropdown_options(raw: Option<&str>) -> Vec<PublicFormFieldOption> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if text.starts_with('[') {
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) {
            for item in items {
                let (label_opt, color_opt) = match item {
                    Value::String(s) => (Some(s), None),
                    Value::Object(obj) => {
                        let label = obj
                            .get("label")
                            .or_else(|| obj.get("value"))
                            .and_then(Value::as_str)
                            .map(String::from);
                        let color = obj
                            .get("color")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(String::from);
                        (label, color)
                    }
                    _ => (None, None),
                };
                if let Some(label) = label_opt.map(|s| s.trim().to_string()) {
                    if !label.is_empty() && seen.insert(label.clone()) {
                        out.push(PublicFormFieldOption {
                            value: label.clone(),
                            label,
                            color: color_opt,
                        });
                    }
                }
            }
            return out;
        }
    }

    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(PublicFormFieldOption {
                value: trimmed.to_string(),
                label: trimmed.to_string(),
                color: None,
            });
        }
    }
    out
}

fn to_record_options(
    records: &[FormRecordOption],
    allowed_ids: &[String],
    must_choose: bool,
) -> Vec<PublicFormFieldOption> {
    if must_choose && allowed_ids.is_empty() {
        return Vec::new();
    }
    let allowed_set: Option<HashSet<&str>> = if allowed_ids.is_empty() {
        None
    } else {
        Some(allowed_ids.iter().map(String::as_str).collect())
    };
    let mut out = Vec::new();
    for rec in records {
        let lower_id = rec.id.to_ascii_lowercase();
        if let Some(ref set) = allowed_set {
            if !set.contains(lower_id.as_str()) {
                continue;
            }
        }
        out.push(PublicFormFieldOption {
            value: lower_id,
            label: rec.name.clone(),
            color: rec.color.clone(),
        });
    }
    out
}

fn question_asked_for_template(
    is_required: bool,
    is_hidden: bool,
    is_locked: bool,
    setting: Option<&str>,
) -> (bool, bool) {
    if is_locked {
        return (true, true);
    }
    match setting {
        Some("Required") => (true, true),
        Some("Optional") => (true, false),
        Some("Hidden") => (false, false),
        _ => (!is_hidden, !is_hidden && is_required),
    }
}

fn fields_for_template(
    fields: &[PublicFormField],
    field_settings: Option<&BTreeMap<String, String>>,
    locked_field_ids: &HashSet<String>,
) -> Vec<PublicFormField> {
    let mut out = Vec::new();
    for field in fields {
        let setting = field_settings.and_then(|fs| fs.get(&field.id).map(String::as_str));
        let (is_asked, is_required) = question_asked_for_template(
            field.is_required,
            field.is_hidden,
            locked_field_ids.contains(&field.id),
            setting,
        );
        if !is_asked {
            continue;
        }
        let mut copy = field.clone();
        copy.is_required = is_required;
        copy.is_hidden = false;
        out.push(copy);
    }
    out
}

fn get_form_template_answers(
    stored_answers: &Map<String, Value>,
    fields: &[PublicFormField],
) -> Map<String, Value> {
    let mut out = Map::new();
    for field in fields {
        if field.is_file_field {
            continue;
        }
        let Some(raw) = stored_answers.get(&field.id) else {
            continue;
        };
        let mut opt_field = field.clone();
        opt_field.is_required = false;
        let kept = keep_offered_choices(&opt_field, raw);
        let mut errs = Vec::new();
        if let Some(valid) = validate_one_answer(&opt_field, &kept, &mut errs) {
            if errs.is_empty() {
                out.insert(field.id.clone(), valid);
            }
        }
    }
    out
}

fn keep_offered_choices(field: &PublicFormField, answer: &Value) -> Value {
    if field.field_type != "MultiSelectDropdown" {
        return answer.clone();
    }
    let Some(arr) = answer.as_array() else {
        return answer.clone();
    };
    let max_choices = field
        .options
        .as_ref()
        .map(|o| o.len().max(FORM_MULTI_SELECT_MAX_CHOICES))
        .unwrap_or(FORM_MULTI_SELECT_MAX_CHOICES);
    if arr.len() > max_choices || arr.iter().any(|v| v.is_object() || v.is_array()) {
        return answer.clone();
    }
    let filtered: Vec<Value> = arr
        .iter()
        .filter(|entry| {
            let cleaned = match entry {
                Value::String(s) => Value::String(clean_scalar_answer(s)),
                other => (*other).clone(),
            };
            find_option(field, &cleaned).is_some()
        })
        .cloned()
        .collect();
    Value::Array(filtered)
}

fn format_branding_image(
    raw: Option<&(String, Vec<u8>)>,
    allowed_types: &[&str],
    max_bytes: usize,
) -> Option<Value> {
    let (file_type, bytes) = raw?;
    let mime = file_type.trim().to_ascii_lowercase();
    if !allowed_types.contains(&mime.as_str()) || bytes.is_empty() || bytes.len() > max_bytes {
        return None;
    }
    Some(json!({
        "type": mime,
        "data": BASE64_STANDARD.encode(bytes),
    }))
}

/// Builds the exact legacy `PublicForm` payload and server-side bindings
/// (`FormPublic.buildPublicForm`).
pub fn build_public_form(
    form: &FormRecord,
    inputs: &FormBuildInputs,
    is_captcha_required: bool,
) -> BuiltPublicForm {
    let target_type = FormTargetType::from_stored(&form.target_type);
    let custom_by_id: HashMap<String, &FormCustomFieldDef> = inputs
        .custom_fields
        .iter()
        .filter(|d| !d.name.is_empty())
        .map(|d| (d.id.to_ascii_lowercase(), d))
        .collect();

    let parsed_fields = read_form_fields(&form.fields);
    let mut bindings: HashMap<String, FormFieldBinding> = HashMap::new();
    let mut all_fields: Vec<PublicFormField> = Vec::new();
    let mut locked_field_ids: HashSet<String> = HashSet::new();
    let mut asked_custom_field_names: HashSet<String> = HashSet::new();

    for field in parsed_fields {
        let mut base = PublicFormField {
            id: field.id.clone(),
            label: field.label.clone(),
            field_type: "Text".to_string(),
            is_required: field.is_required,
            help_text: field.help_text.clone(),
            options: None,
            max_length: None,
            is_file_field: false,
            default_value: None,
            is_hidden: false,
            visible_when: field.visible_when.clone(),
        };

        match field.source {
            FormFieldSource::Question => {
                let ft = normalize_field_type(field.field_type.as_deref());
                base.field_type = ft.to_string();
                if is_choice_type(ft) {
                    let opts = parse_dropdown_options(field.dropdown_options.as_deref());
                    if opts.is_empty() {
                        continue;
                    }
                    base.options = Some(opts);
                } else if is_text_type(ft) {
                    base.max_length = Some(FORM_TEXT_ANSWER_MAX_LENGTH);
                } else if is_file_type(ft) {
                    base.is_file_field = true;
                }
                bindings.insert(
                    field.id.clone(),
                    FormFieldBinding::Question {
                        label: field.label.clone(),
                        field_type: ft.to_string(),
                    },
                );
            }
            FormFieldSource::TargetField => {
                let Some(tf_key) = field.target_field.as_deref() else {
                    continue;
                };
                let Some(def) = get_form_target_field(target_type, tf_key) else {
                    continue;
                };
                base.field_type = def.input_type.to_string();
                if let Some(source) = def.options_source {
                    let records = inputs
                        .record_options
                        .get(&source)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let opts = to_record_options(
                        records,
                        &field.allowed_option_ids,
                        def.must_choose_options,
                    );
                    if opts.is_empty() {
                        continue;
                    }
                    if base.field_type == "Dropdown" {
                        if let Some(default_val) = inputs.default_option_values.get(def.key) {
                            let lower = default_val.to_ascii_lowercase();
                            if opts.iter().any(|o| o.value == lower) {
                                base.default_value = Some(lower);
                            }
                        }
                    }
                    base.options = Some(opts);
                } else if let Some(max_len) = def.max_length {
                    base.max_length = Some(max_len);
                }
                bindings.insert(
                    field.id.clone(),
                    FormFieldBinding::TargetField {
                        label: field.label.clone(),
                        definition: def,
                    },
                );
                if def.is_required_by_target && !def.has_default {
                    locked_field_ids.insert(field.id.clone());
                }
            }
            FormFieldSource::TargetCustomField => {
                let Some(cf_id) = field.custom_field_id.as_deref() else {
                    continue;
                };
                let Some(def) = custom_by_id.get(cf_id).copied() else {
                    continue;
                };
                if !asked_custom_field_names.insert(def.name.clone()) {
                    continue;
                }
                let ft = normalize_field_type(def.custom_field_type.as_deref());
                base.field_type = ft.to_string();
                if is_choice_type(ft) {
                    let opts = parse_dropdown_options(def.dropdown_options.as_deref());
                    if opts.is_empty() {
                        continue;
                    }
                    base.options = Some(opts);
                } else if is_text_type(ft) {
                    base.max_length = Some(FORM_TEXT_ANSWER_MAX_LENGTH);
                } else if is_file_type(ft) {
                    base.is_file_field = true;
                }
                bindings.insert(
                    field.id.clone(),
                    FormFieldBinding::TargetCustomField {
                        label: field.label.clone(),
                        custom_field_name: def.name.clone(),
                        custom_field_type: ft.to_string(),
                    },
                );
            }
            FormFieldSource::Submitter => {
                let sf = field.submitter_field.unwrap_or(FormSubmitterField::Name);
                match sf {
                    FormSubmitterField::Email => {
                        base.field_type = "Email".to_string();
                        base.max_length = Some(FORM_SUBMITTER_EMAIL_MAX_LENGTH);
                    }
                    FormSubmitterField::Name => {
                        base.field_type = "Text".to_string();
                        base.max_length = Some(FORM_SUBMITTER_NAME_MAX_LENGTH);
                    }
                }
                bindings.insert(
                    field.id.clone(),
                    FormFieldBinding::Submitter {
                        label: field.label.clone(),
                        submitter_field: sf,
                    },
                );
            }
        }

        if field.is_hidden {
            base.is_required = false;
            base.is_hidden = true;
        }
        all_fields.push(base);
    }

    let stored_templates = read_form_templates(form.templates.as_ref());
    let mut settings_by_template: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    let mut asked_by_a_template: HashSet<String> = HashSet::new();

    for tpl in &stored_templates {
        let mut settings = BTreeMap::new();
        for field in &all_fields {
            if locked_field_ids.contains(&field.id) {
                continue;
            }
            if let Some(setting) = tpl.field_settings.get(&field.id) {
                settings.insert(field.id.clone(), setting.clone());
                if setting != "Hidden" {
                    asked_by_a_template.insert(field.id.clone());
                }
            }
        }
        settings_by_template.insert(tpl.id.clone(), settings);
    }

    let public_fields: Vec<PublicFormField> = all_fields
        .iter()
        .filter(|f| !f.is_hidden || asked_by_a_template.contains(&f.id))
        .cloned()
        .collect();
    let page_field_ids: HashSet<String> = public_fields.iter().map(|f| f.id.clone()).collect();

    let mut public_templates = Vec::new();
    for tpl in &stored_templates {
        let mut told = BTreeMap::new();
        if let Some(settings) = settings_by_template.get(&tpl.id) {
            for (fid, setting) in settings {
                if page_field_ids.contains(fid) {
                    told.insert(fid.clone(), setting.clone());
                }
            }
        }
        let tpl_asked_fields = fields_for_template(&public_fields, Some(&told), &locked_field_ids);
        let tpl_answers = get_form_template_answers(&tpl.answers, &tpl_asked_fields);
        public_templates.push(PublicFormTemplate {
            id: tpl.id.clone(),
            name: tpl.name.clone(),
            is_default: tpl.is_default,
            answers: tpl_answers,
            field_settings: told,
        });
    }

    let mut public_obj = Map::new();
    public_obj.insert("name".to_string(), Value::String(form.title.clone()));
    if !form.description.trim().is_empty() {
        public_obj.insert(
            "description".to_string(),
            Value::String(form.description.clone()),
        );
    }
    public_obj.insert(
        "fields".to_string(),
        Value::Array(
            public_fields
                .iter()
                .map(PublicFormField::to_public_json)
                .collect(),
        ),
    );
    public_obj.insert(
        "isCaptchaRequired".to_string(),
        Value::Bool(is_captcha_required),
    );

    if let Some(logo) = format_branding_image(
        form.branding_logo.as_ref(),
        FORM_LOGO_IMAGE_TYPES,
        FORM_LOGO_MAX_BYTES,
    ) {
        public_obj.insert("logo".to_string(), logo);
        if let Some(alt) = form
            .logo_alt_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            public_obj.insert(
                "logoAltText".to_string(),
                Value::String(alt.chars().take(100).collect()),
            );
        }
    }
    if let Some(favicon) = format_branding_image(
        form.branding_favicon.as_ref(),
        FORM_FAVICON_IMAGE_TYPES,
        FORM_FAVICON_MAX_BYTES,
    ) {
        public_obj.insert("favicon".to_string(), favicon);
    }
    if !public_templates.is_empty() {
        public_obj.insert(
            "templates".to_string(),
            Value::Array(
                public_templates
                    .iter()
                    .map(PublicFormTemplate::to_public_json)
                    .collect(),
            ),
        );
    }
    if form.enable_follow_ups {
        public_obj.insert("isFollowUpOn".to_string(), Value::Bool(true));
    }

    BuiltPublicForm {
        public_json: Value::Object(public_obj),
        public_fields,
        all_fields,
        locked_field_ids,
        bindings,
        stored_templates,
        public_templates,
    }
}

/// Questions split between what the page asked vs what only the template answers.
#[derive(Debug)]
pub struct FormQuestionsForTemplate {
    /// Questions the submitter was asked.
    pub asked: Vec<PublicFormField>,
    /// Questions hidden from the submitter (answered only by the template).
    pub answered_by_template: Vec<PublicFormField>,
}

/// Splits `built` fields according to `template_id` (`getFormQuestionsForTemplate`).
pub fn get_form_questions_for_template(
    built: &BuiltPublicForm,
    template_id: Option<&str>,
) -> FormQuestionsForTemplate {
    let public_tpl = template_id.and_then(|id| built.public_templates.iter().find(|t| t.id == id));
    let asked = fields_for_template(
        &built.public_fields,
        public_tpl.map(|t| &t.field_settings),
        &built.locked_field_ids,
    );
    let asked_ids: HashSet<&str> = asked.iter().map(|f| f.id.as_str()).collect();
    let answered_by_template = built
        .all_fields
        .iter()
        .filter(|f| !asked_ids.contains(f.id.as_str()))
        .cloned()
        .collect();
    FormQuestionsForTemplate {
        asked,
        answered_by_template,
    }
}

/// Computes hidden-field answers from the chosen template (`getFormTemplateAnswers`).
pub fn resolve_hidden_template_answers(
    built: &BuiltPublicForm,
    template_id: Option<&str>,
    answered_by_template: &[PublicFormField],
) -> Map<String, Value> {
    let Some(tpl_id) = template_id else {
        return Map::new();
    };
    let Some(tpl) = built.stored_templates.iter().find(|t| t.id == tpl_id) else {
        return Map::new();
    };
    get_form_template_answers(&tpl.answers, answered_by_template)
}

// ============================================================================
// Answer Cleaning & Validation (`FormPublic.ts`)
// ============================================================================

fn clean_single_line_answer(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_space = false;
    for ch in raw.chars() {
        let mapped = if ch.is_control() { ' ' } else { ch };
        if mapped == ' ' {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(mapped);
            last_space = false;
        }
    }
    out.trim().to_string()
}

fn clean_multi_line_answer(raw: &str) -> String {
    let no_nul: String = raw.chars().filter(|&c| c != '\0').collect();
    // Drop a single leading blank line if present (`LEADING_BLANK_LINES = /^\s*\n/`).
    let stripped = if let Some(idx) = no_nul.find('\n') {
        if no_nul[..idx].chars().all(char::is_whitespace) {
            &no_nul[idx + 1..]
        } else {
            no_nul.as_str()
        }
    } else {
        no_nul.as_str()
    };
    stripped.trim_end().to_string()
}

fn clean_scalar_answer(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\0')
        .collect::<String>()
        .trim()
        .to_string()
}

fn is_whole_email_address(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 254 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return false;
    }
    if !local
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-.".contains(&b))
    {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn is_value_empty(val: &Value) -> bool {
    match val {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(arr) => arr.is_empty(),
        _ => false,
    }
}

fn clean_answer(field: &PublicFormField, raw: &Value) -> Value {
    match raw {
        Value::String(s) => match field.field_type.as_str() {
            "Text" => Value::String(clean_single_line_answer(s)),
            "LongText" | "Markdown" => Value::String(clean_multi_line_answer(s)),
            "Boolean" => {
                let text = clean_scalar_answer(s);
                if text == "true" {
                    Value::Bool(true)
                } else if text == "false" {
                    Value::Bool(false)
                } else {
                    Value::String(text)
                }
            }
            "MultiSelectDropdown" => {
                let text = clean_scalar_answer(s);
                if text.is_empty() {
                    Value::Array(Vec::new())
                } else {
                    Value::Array(vec![Value::String(text)])
                }
            }
            _ => Value::String(clean_scalar_answer(s)),
        },
        Value::Array(arr) if field.field_type == "MultiSelectDropdown" => {
            let mut entries = Vec::new();
            let mut seen = HashSet::new();
            for item in arr {
                let cleaned = match item {
                    Value::String(s) => Value::String(clean_scalar_answer(s)),
                    other => other.clone(),
                };
                if cleaned.as_str() == Some("") {
                    continue;
                }
                let key = serde_json::to_string(&cleaned).unwrap_or_default();
                if seen.insert(key) {
                    entries.push(cleaned);
                }
            }
            Value::Array(entries)
        }
        _ => raw.clone(),
    }
}

fn find_option<'a>(field: &'a PublicFormField, val: &Value) -> Option<&'a PublicFormFieldOption> {
    let text = match val {
        Value::String(s) => s.clone(),
        Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => n.to_string(),
        _ => return None,
    };
    let options = field.options.as_deref().unwrap_or(&[]);
    if let Some(exact) = options.iter().find(|o| o.value == text) {
        return Some(exact);
    }
    let lower = text.to_ascii_lowercase();
    if is_valid_uuid_str(&lower) {
        return options.iter().find(|o| o.value == lower);
    }
    None
}

fn is_form_field_visible(field: &PublicFormField, raw_answers: &Map<String, Value>) -> bool {
    let Some(cond) = &field.visible_when else {
        return true;
    };
    let val = raw_answers.get(&cond.field_id);
    let as_text = match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(arr)) => arr
            .first()
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        Some(Value::Object(_)) => String::new(),
    };
    let non_empty = match val {
        None | Some(Value::Null) => false,
        Some(Value::Array(arr)) => !arr.is_empty(),
        Some(Value::Bool(b)) => *b,
        _ => !as_text.is_empty(),
    };
    let expected = cond.value.as_deref().unwrap_or("").trim();
    match cond.operator.as_str() {
        "equals" => {
            if let Some(Value::Array(arr)) = val {
                arr.iter()
                    .any(|v| v.as_str().is_some_and(|s| s.trim() == expected))
            } else {
                as_text == expected
            }
        }
        "not-equals" => {
            if let Some(Value::Array(arr)) = val {
                !arr.iter()
                    .any(|v| v.as_str().is_some_and(|s| s.trim() == expected))
            } else {
                as_text != expected
            }
        }
        "is-not-empty" => non_empty,
        "is-empty" => !non_empty,
        _ => true,
    }
}

fn validate_one_answer(
    field: &PublicFormField,
    raw: &Value,
    errors: &mut Vec<String>,
) -> Option<Value> {
    let label = &field.label;
    if field.is_file_field {
        return validate_file_answer(field, raw, errors);
    }
    if raw.is_object() {
        if field.field_type == "MultiSelectDropdown" {
            errors.push(format!(
                "{label} takes a list of its options, not an object."
            ));
        } else {
            errors.push(format!("{label} takes one answer, not an object."));
        }
        return None;
    }
    if let Some(arr) = raw.as_array() {
        if !arr.is_empty() {
            if field.field_type != "MultiSelectDropdown" {
                errors.push(format!("{label} takes one answer, not a list."));
                return None;
            }
            let max_choices = field
                .options
                .as_ref()
                .map(|o| o.len().max(FORM_MULTI_SELECT_MAX_CHOICES))
                .unwrap_or(FORM_MULTI_SELECT_MAX_CHOICES);
            if arr.len() > max_choices {
                errors.push(format!(
                    "{label} cannot have more than {max_choices} choices."
                ));
                return None;
            }
            if arr
                .iter()
                .any(|entry| entry.is_object() || entry.is_array())
            {
                errors.push(format!(
                    "{label} takes a list of its options, not lists or objects within it."
                ));
                return None;
            }
        }
    }

    let cleaned = clean_answer(field, raw);
    if is_value_empty(&cleaned) {
        if field.is_required {
            if field.field_type == "Boolean" {
                errors.push(format!("{label} must be checked."));
            } else {
                errors.push(format!("{label} is required."));
            }
        }
        return None;
    }

    match field.field_type.as_str() {
        "Text" | "LongText" | "Markdown" | "Email" => {
            let Some(text) = cleaned.as_str() else {
                errors.push(format!("{label} must be text."));
                return None;
            };
            let max_len = field.max_length.unwrap_or(FORM_TEXT_ANSWER_MAX_LENGTH);
            if text.chars().count() > max_len {
                errors.push(format!("{label} cannot be more than {max_len} characters."));
                return None;
            }
            if field.field_type == "Email" {
                if !is_whole_email_address(text) {
                    errors.push(format!("{label} is not a valid email address."));
                    return None;
                }
                return Some(Value::String(text.to_ascii_lowercase()));
            }
            Some(Value::String(text.to_string()))
        }
        "Boolean" => {
            let Some(b) = cleaned.as_bool() else {
                errors.push(format!("{label} must be checked or unchecked."));
                return None;
            };
            if field.is_required && !b {
                errors.push(format!("{label} must be checked."));
                return None;
            }
            Some(Value::Bool(b))
        }
        "Dropdown" => {
            let Some(opt) = find_option(field, &cleaned) else {
                errors.push(format!(
                    "{label} must be one of the options the form lists."
                ));
                return None;
            };
            Some(Value::String(opt.value.clone()))
        }
        "MultiSelectDropdown" => {
            let entries: Vec<Value> = match cleaned {
                Value::Array(arr) => arr,
                other => vec![other],
            };
            let mut chosen = Vec::new();
            for entry in &entries {
                let Some(opt) = find_option(field, entry) else {
                    errors.push(format!(
                        "{label} must be chosen from the options the form lists."
                    ));
                    return None;
                };
                if !chosen.iter().any(|c| c == &opt.value) {
                    chosen.push(opt.value.clone());
                }
            }
            Some(Value::Array(
                chosen.into_iter().map(Value::String).collect(),
            ))
        }
        "Number" => match &cleaned {
            Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => Some(cleaned),
            Value::String(s) if s.parse::<f64>().is_ok_and(f64::is_finite) => Some(cleaned),
            _ => {
                errors.push(format!("{label} must be a valid number."));
                None
            }
        },
        "Date" => {
            let Some(s) = cleaned.as_str() else {
                errors.push(format!("{label} must be a valid date."));
                return None;
            };
            if NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
                || DateTime::parse_from_rfc3339(s).is_ok()
            {
                Some(Value::String(s.to_string()))
            } else {
                errors.push(format!("{label} must be a valid date."));
                None
            }
        }
        "DateTime" => {
            let Some(s) = cleaned.as_str() else {
                errors.push(format!("{label} must be a valid date and time."));
                return None;
            };
            if parse_datetime_answer(s).is_some() {
                Some(Value::String(s.to_string()))
            } else {
                errors.push(format!("{label} must be a valid date and time."));
                None
            }
        }
        _ => None,
    }
}

fn validate_file_answer(
    field: &PublicFormField,
    raw: &Value,
    errors: &mut Vec<String>,
) -> Option<Value> {
    let label = &field.label;
    let is_multiple = field.field_type == "MultipleFiles";
    if is_value_empty(raw) {
        if field.is_required {
            errors.push(format!("{label} is required."));
        }
        return None;
    }
    if raw.is_array() && !is_multiple {
        errors.push(format!("{label} takes one file."));
        return None;
    }
    let entries: Vec<&Value> = match raw {
        Value::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    let max_files = if is_multiple {
        FORM_FILE_QUESTION_MAX_FILES
    } else {
        1
    };
    if entries.len() > max_files {
        errors.push(format!("{label} takes at most {max_files} files."));
        return None;
    }
    let mut kept = Vec::new();
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            errors.push(format!(
                "{label} takes a file chosen on the form, with its name, its type and its contents."
            ));
            return None;
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .map(clean_single_line_answer)
            .filter(|s| !s.is_empty())
        else {
            errors.push(format!(
                "{label} takes a file chosen on the form, with its name, its type and its contents."
            ));
            return None;
        };
        let Some(file_type) = obj
            .get("fileType")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
        else {
            errors.push(format!(
                "{label} takes a file chosen on the form, with its name, its type and its contents."
            ));
            return None;
        };
        let Some(data) = obj.get("data").and_then(Value::as_str) else {
            errors.push(format!(
                "{label} takes a file chosen on the form, with its name, its type and its contents."
            ));
            return None;
        };
        if !CUSTOM_FIELD_FILE_MIME_TYPES.contains(&file_type.as_str()) {
            errors.push(format!(
                "{label} takes PDF, Office and OpenDocument files, pictures, text, CSV, JSON, ZIP or PCAP files."
            ));
            return None;
        }
        let Ok(decoded) = BASE64_STANDARD.decode(data) else {
            errors.push(format!(
                "{label} takes a file chosen on the form, with its name, its type and its contents."
            ));
            return None;
        };
        if decoded.is_empty() {
            errors.push(format!("A file in {label} is empty."));
            return None;
        }
        if decoded.len() > FORM_FILE_MAX_SIZE_IN_BYTES {
            errors.push(format!("Each file in {label} can be at most 10 MB."));
            return None;
        }
        kept.push(json!({
            "name": name,
            "fileType": file_type,
            "data": data,
        }));
    }
    if is_multiple {
        Some(Value::Array(kept))
    } else {
        kept.into_iter().next()
    }
}

/// Validates a submission's `data` object against `fields` (`validateFormSubmission`).
pub fn validate_form_submission(
    fields: &[PublicFormField],
    data: &Value,
) -> Result<Map<String, Value>, String> {
    let Some(data_obj) = data.as_object() else {
        return Err("The submission must be an object holding the form's answers.".to_string());
    };
    let mut errors = Vec::new();
    let raw_answers: Map<String, Value> = match data_obj.get("answers") {
        Some(Value::Object(map)) => map.clone(),
        None | Some(Value::Null) => Map::new(),
        Some(_) => {
            errors.push("The answers must be an object keyed by question.".to_string());
            Map::new()
        }
    };

    let mut accepted = Map::new();
    for field in fields {
        if !is_form_field_visible(field, &raw_answers) {
            continue;
        }
        let raw = raw_answers.get(&field.id).unwrap_or(&Value::Null);
        if let Some(valid) = validate_one_answer(field, raw, &mut errors) {
            accepted.insert(field.id.clone(), valid);
        }
    }

    let mut file_count: usize = 0;
    let mut file_bytes: usize = 0;
    for field in fields {
        if !field.is_file_field {
            continue;
        }
        if let Some(val) = accepted.get(&field.id) {
            let items: Vec<&Value> = match val {
                Value::Array(arr) => arr.iter().collect(),
                other => vec![other],
            };
            for item in items {
                if let Some(data_str) = item.get("data").and_then(Value::as_str) {
                    file_count = file_count.saturating_add(1);
                    if let Ok(decoded) = BASE64_STANDARD.decode(data_str) {
                        file_bytes = file_bytes.saturating_add(decoded.len());
                    }
                }
            }
        }
    }
    if file_count > FORM_SUBMISSION_MAX_FILES {
        errors.push("A response can carry at most 10 files.".to_string());
    } else if file_bytes > FORM_SUBMISSION_FILES_MAX_TOTAL_SIZE_IN_BYTES {
        errors.push("The files of a response can be at most 20 MB together.".to_string());
    }

    if !errors.is_empty() {
        return Err(errors.join(" "));
    }
    Ok(accepted)
}

/// Parses an ISO-8601 or HTML `datetime-local` (`YYYY-MM-DDTHH:MM` / `YYYY-MM-DDTHH:MM:SS`) timestamp.
pub fn parse_datetime_answer(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
        }
    }
    None
}

// ============================================================================
// Submission Answers & Private Note Formatting
// ============================================================================

fn option_label(field: &PublicFormField, value: &Value) -> String {
    let val_str = match value {
        Value::String(s) => s.as_str(),
        _ => "",
    };
    if let Some(opt) = field
        .options
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .find(|o| o.value == val_str)
    {
        if !opt.label.is_empty() {
            return opt.label.clone();
        }
        return opt.value.clone();
    }
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Formats one answer as a person reads it (`getFormAnswerDisplayValue`).
pub fn format_answer_display_value(field: &PublicFormField, value: &Value) -> String {
    match field.field_type.as_str() {
        "Boolean" => {
            if value.as_bool() == Some(true) {
                "Yes".to_string()
            } else {
                "No".to_string()
            }
        }
        "Dropdown" => option_label(field, value),
        "MultiSelectDropdown" => {
            let items: Vec<&Value> = match value {
                Value::Array(arr) => arr.iter().collect(),
                other => vec![other],
            };
            items
                .into_iter()
                .map(|entry| option_label(field, entry))
                .collect::<Vec<_>>()
                .join(", ")
        }
        "File" | "MultipleFiles" => {
            let items: Vec<&Value> = match value {
                Value::Array(arr) => arr.iter().collect(),
                other => vec![other],
            };
            items
                .into_iter()
                .filter_map(|v| v.get("name").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        }
        _ => match value {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        },
    }
}

/// Builds the `FormSubmission.answers` array (`[{ fieldId, label, value, displayValue }]`).
pub fn build_submission_answers_array(
    fields: &[PublicFormField],
    answers: &Map<String, Value>,
) -> Vec<Value> {
    let mut kept = Vec::new();
    for field in fields {
        let Some(val) = answers.get(&field.id) else {
            continue;
        };
        let display = format_answer_display_value(field, val);
        kept.push(json!({
            "fieldId": field.id,
            "label": field.label,
            "value": val,
            "displayValue": display,
        }));
    }
    kept
}

/// Answers sorted by destination (`SortedFormAnswers`).
#[derive(Debug, Default)]
pub struct SortedFormAnswers {
    /// Built-in target fields (`key -> Value`).
    pub target_fields: Map<String, Value>,
    /// Labels of built-in target fields (`key -> label`).
    pub target_field_labels: HashMap<String, String>,
    /// Custom field answers (`customFieldName -> Value`).
    pub custom_fields: Map<String, Value>,
    /// Submitter name (if answered).
    pub submitter_name: Option<String>,
    /// Submitter email (if answered).
    pub submitter_email: Option<String>,
    /// Form's own question answers for the private note (`(label, display_value, is_markdown)`).
    pub note_questions: Vec<(String, String, bool)>,
    /// Stored `File._id` UUIDs for the form's own file questions, attached to the internal note.
    pub note_attachment_file_ids: Vec<Uuid>,
}

fn collect_stored_file_ids(value: &Value, out: &mut Vec<Uuid>) {
    match value {
        Value::Object(obj) => {
            if let Some(id) = obj.get("fileId").and_then(Value::as_str).and_then(id_of) {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_stored_file_ids(item, out);
            }
        }
        _ => {}
    }
}

/// Sorts validated answers into target fields, custom fields, submitter info, and note questions.
pub fn sort_form_answers(
    built: &BuiltPublicForm,
    answers: &Map<String, Value>,
) -> SortedFormAnswers {
    let mut sorted = SortedFormAnswers::default();
    for field in &built.all_fields {
        let Some(binding) = built.bindings.get(&field.id) else {
            continue;
        };
        if let FormFieldBinding::TargetField { label, definition } = binding {
            sorted
                .target_field_labels
                .insert(definition.key.to_string(), label.clone());
        }
        let Some(val) = answers.get(&field.id) else {
            continue;
        };
        match binding {
            FormFieldBinding::TargetField { definition, .. } => {
                sorted
                    .target_fields
                    .insert(definition.key.to_string(), val.clone());
            }
            FormFieldBinding::TargetCustomField {
                custom_field_name, ..
            } => {
                sorted
                    .custom_fields
                    .insert(custom_field_name.clone(), val.clone());
            }
            FormFieldBinding::Submitter {
                submitter_field, ..
            } => {
                if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    match submitter_field {
                        FormSubmitterField::Name => sorted.submitter_name = Some(s.to_string()),
                        FormSubmitterField::Email => {
                            sorted.submitter_email = Some(s.to_ascii_lowercase())
                        }
                    }
                }
            }
            FormFieldBinding::Question { label, field_type } => {
                if matches!(field_type.as_str(), "File" | "MultipleFiles") {
                    collect_stored_file_ids(val, &mut sorted.note_attachment_file_ids);
                }
                let display = format_answer_display_value(field, val);
                if !display.trim().is_empty() {
                    let is_markdown = field_type == "Markdown";
                    sorted
                        .note_questions
                        .push((label.clone(), display, is_markdown));
                }
            }
        }
    }
    sorted
}

/// Renders the private internal note (`getFormSubmissionNote`).
pub fn build_form_submission_note(
    form_name: &str,
    submitter_name: Option<&str>,
    submitter_email: Option<&str>,
    template_name: Option<&str>,
    questions: &[(String, String, bool)],
) -> String {
    let clean_form_name = clean_single_line_answer(form_name);
    let form_part = if clean_form_name.is_empty() {
        "a form".to_string()
    } else {
        format!("the form **{clean_form_name}**")
    };

    let name = submitter_name
        .map(clean_single_line_answer)
        .filter(|s| !s.is_empty());
    let email = submitter_email
        .map(clean_single_line_answer)
        .filter(|s| !s.is_empty())
        .map(|e| {
            if is_whole_email_address(&e) {
                format!("<{e}>")
            } else {
                e
            }
        });

    let sentence = match (name.as_deref(), email.as_deref()) {
        (Some(n), Some(e)) => format!("Submitted through {form_part} by {n} ({e})."),
        (Some(n), None) => format!("Submitted through {form_part} by {n}."),
        (None, Some(e)) => format!("Submitted through {form_part} by {e}."),
        (None, None) => format!("Submitted anonymously through {form_part}."),
    };

    let mut parts = vec![sentence];
    if let Some(tpl) = template_name
        .map(clean_single_line_answer)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("Started from the template **{tpl}**."));
    }
    for (label, value, is_markdown) in questions {
        let clean_label = clean_single_line_answer(label);
        let heading = if clean_label.is_empty() {
            "Question"
        } else {
            clean_label.as_str()
        };
        if *is_markdown {
            parts.push(format!("**{heading}**\n\n{value}"));
        } else {
            parts.push(format!("**{heading}**  \n{value}"));
        }
    }
    parts.join("\n\n")
}

// ============================================================================
// Target Settings Helpers
// ============================================================================

fn target_setting_string(settings: Option<&Value>, key: &str) -> Option<String> {
    settings
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn extract_uuid_value(val: &Value) -> Option<Uuid> {
    match val {
        Value::String(s) => id_of(s.trim()),
        Value::Object(obj) => {
            if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") {
                obj.get("value").and_then(Value::as_str).and_then(id_of)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn target_setting_uuid(settings: Option<&Value>, key: &str) -> Option<Uuid> {
    settings
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(extract_uuid_value)
}

fn target_setting_uuids(settings: Option<&Value>, key: &str) -> Vec<Uuid> {
    let Some(arr) = settings
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(u) = extract_uuid_value(item) {
            if !out.contains(&u) {
                out.push(u);
            }
        }
    }
    out
}

fn target_setting_bool(settings: Option<&Value>, key: &str) -> bool {
    settings
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn answer_uuids(val: Option<&Value>) -> Vec<Uuid> {
    let mut out = Vec::new();
    match val {
        Some(Value::String(s)) => {
            if let Some(u) = id_of(s) {
                out.push(u);
            }
        }
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(u) = item.as_str().and_then(id_of) {
                    if !out.contains(&u) {
                        out.push(u);
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn merge_uuids(first: Vec<Uuid>, second: Vec<Uuid>) -> Vec<Uuid> {
    let mut out = first;
    for u in second {
        if !out.contains(&u) {
            out.push(u);
        }
    }
    out
}

/// Applies Node's `IncidentService` template fallback rule: the template's list
/// (labels, monitors, on-call policies) is used ONLY when neither the submitter's
/// answers nor the form's `targetSettings` produced any usable IDs.
pub fn resolve_template_fallback_ids(explicit: Vec<Uuid>, template: Vec<Uuid>) -> Vec<Uuid> {
    if explicit.is_empty() {
        template
    } else {
        explicit
    }
}

async fn pg_delete_stored_files(pool: &PgPool, project_uuid: Uuid, file_ids: &[Uuid]) {
    if file_ids.is_empty() {
        return;
    }
    let _ = sqlx::query(r#"DELETE FROM "File" WHERE "projectId" = $1 AND "_id" = ANY($2)"#)
        .bind(project_uuid)
        .bind(file_ids)
        .execute(pool)
        .await;
}

async fn pg_store_one_submission_file(
    pool: &PgPool,
    project_uuid: Uuid,
    entry: &Value,
) -> Result<Option<(Value, Uuid)>, PlatformError> {
    let Some(obj) = entry.as_object() else {
        return Ok(None);
    };
    if obj.get("fileId").and_then(Value::as_str).is_some() {
        return Ok(None);
    }
    let Some(data_b64) = obj.get("data").and_then(Value::as_str) else {
        return Ok(None);
    };
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("attachment");
    let file_type = obj
        .get("fileType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("application/octet-stream");
    let decoded = BASE64_STANDARD.decode(data_b64).map_err(|_| {
        PlatformError::BadData("Uploaded file data could not be decoded.".to_string())
    })?;
    let file_uuid = Uuid::new_v4();
    let slug = slug_of(name, "file");
    sqlx::query(
        r#"INSERT INTO "File" (
               "_id", "projectId", "name", "fileType", "file", "slug",
               "isPublic", "createdByUserId", "version", "createdByActorType",
               "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, $5, $6, FALSE, NULL, 1, $7, NOW(), NOW())"#,
    )
    .bind(file_uuid)
    .bind(project_uuid)
    .bind(name)
    .bind(file_type)
    .bind(&decoded)
    .bind(slug)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    let stored = json!({
        "fileId": file_uuid.to_string(),
        "name": name,
        "fileType": file_type,
        "sizeInBytes": decoded.len(),
    });
    Ok(Some((stored, file_uuid)))
}

/// Decodes and inserts every uploaded file answer into `"File"`, replacing the
/// base64 payload in `answers` with Node's `CustomFieldFile` metadata.
async fn pg_store_submission_files(
    pool: &PgPool,
    project_uuid: Uuid,
    fields: &[PublicFormField],
    answers: &Map<String, Value>,
) -> Result<(Map<String, Value>, Vec<Uuid>), PlatformError> {
    let mut rewritten = answers.clone();
    let mut stored_ids: Vec<Uuid> = Vec::new();
    for field in fields {
        if !field.is_file_field {
            continue;
        }
        let Some(raw) = answers.get(&field.id) else {
            continue;
        };
        let result: Result<Value, PlatformError> = match raw {
            Value::Array(items) => {
                let mut replaced = Vec::with_capacity(items.len());
                let mut err_out = None;
                for item in items {
                    match pg_store_one_submission_file(pool, project_uuid, item).await {
                        Ok(Some((val, fid))) => {
                            stored_ids.push(fid);
                            replaced.push(val);
                        }
                        Ok(None) => replaced.push(item.clone()),
                        Err(err) => {
                            err_out = Some(err);
                            break;
                        }
                    }
                }
                match err_out {
                    Some(err) => Err(err),
                    None => Ok(Value::Array(replaced)),
                }
            }
            other => match pg_store_one_submission_file(pool, project_uuid, other).await {
                Ok(Some((val, fid))) => {
                    stored_ids.push(fid);
                    Ok(val)
                }
                Ok(None) => Ok(other.clone()),
                Err(err) => Err(err),
            },
        };
        match result {
            Ok(val) => {
                rewritten.insert(field.id.clone(), val);
            }
            Err(err) => {
                pg_delete_stored_files(pool, project_uuid, &stored_ids).await;
                return Err(err);
            }
        }
    }
    Ok((rewritten, stored_ids))
}

fn default_option_values_for_form(form: &FormRecord) -> HashMap<String, String> {
    let mut defaults = HashMap::new();
    match FormTargetType::from_stored(&form.target_type) {
        FormTargetType::Incident => {
            if let Some(sev) =
                target_setting_uuid(form.target_settings.as_ref(), "incidentSeverityId")
            {
                defaults.insert("incidentSeverityId".to_string(), sev.to_string());
            }
        }
        FormTargetType::Alert => {
            if let Some(sev) = target_setting_uuid(form.target_settings.as_ref(), "alertSeverityId")
            {
                defaults.insert("alertSeverityId".to_string(), sev.to_string());
            }
        }
        FormTargetType::ScheduledMaintenance => {}
    }
    defaults
}

fn resolve_submission_title(
    answered: Option<&Value>,
    settings: Option<&Value>,
    form: &FormRecord,
    max_len: usize,
) -> String {
    let chosen = answered
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| target_setting_string(settings, "defaultTitle"))
        .unwrap_or_else(|| {
            if form.title.trim().is_empty() {
                "Form Submission".to_string()
            } else {
                form.title.trim().to_string()
            }
        });
    chosen.chars().take(max_len).collect()
}

fn format_number_with_prefix(prefix: Option<&str>, number: i32) -> String {
    match prefix.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!("{p}{number}"),
        None => format!("#{number}"),
    }
}

fn slug_of(name: &str, fallback: &str) -> String {
    Slug::get_slug(
        if name.trim().is_empty() {
            fallback
        } else {
            name
        },
        Some(100),
    )
}

// ============================================================================
// PostgreSQL Loaders & Record Creation for Public Form Routes
// ============================================================================

/// Loads project custom field definitions, record options, and default option
/// values for `form` from PostgreSQL (`FormService.buildPublicFormFor`).
pub async fn pg_load_form_build_inputs(
    pool: Option<&PgPool>,
    form: &FormRecord,
) -> Result<FormBuildInputs, PlatformError> {
    let mut inputs = FormBuildInputs {
        default_option_values: default_option_values_for_form(form),
        ..FormBuildInputs::default()
    };
    let (Some(pool), Some(project_uuid)) = (pool, id_of(&form.project_id)) else {
        return Ok(inputs);
    };

    let target_type = FormTargetType::from_stored(&form.target_type);
    let parsed_fields = read_form_fields(&form.fields);

    let asks_custom_field = parsed_fields
        .iter()
        .any(|f| f.source == FormFieldSource::TargetCustomField);
    if asks_custom_field {
        let cf_table = match target_type {
            FormTargetType::Incident => "IncidentCustomField",
            FormTargetType::Alert => "AlertCustomField",
            FormTargetType::ScheduledMaintenance => "ScheduledMaintenanceCustomField",
        };
        let sql = format!(
            r#"SELECT "_id", "name", "customFieldType", "dropdownOptions"
               FROM "{cf_table}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "name" ASC
               LIMIT 1000"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_uuid)
            .fetch_all(pool)
            .await
            .map_err(failed)?;
        for row in &rows {
            let id = id_text(row, "_id").map_err(failed)?;
            let name: String = row.try_get("name").map_err(failed)?;
            let custom_field_type: Option<String> =
                row.try_get("customFieldType").map_err(failed)?;
            let dropdown_options: Option<String> =
                row.try_get("dropdownOptions").map_err(failed)?;
            inputs.custom_fields.push(FormCustomFieldDef {
                id: id.to_ascii_lowercase(),
                name,
                custom_field_type,
                dropdown_options,
            });
        }
    }

    // Per option source: None means load all rows, Some(set) means load only those IDs.
    let mut wanted: BTreeMap<FormTargetOptionsSource, Option<HashSet<Uuid>>> = BTreeMap::new();
    for field in &parsed_fields {
        if field.source != FormFieldSource::TargetField {
            continue;
        }
        let Some(tf_key) = field.target_field.as_deref() else {
            continue;
        };
        let Some(def) = get_form_target_field(target_type, tf_key) else {
            continue;
        };
        let Some(source) = def.options_source else {
            continue;
        };
        if field.allowed_option_ids.is_empty() {
            if !def.must_choose_options {
                wanted.insert(source, None);
            }
            continue;
        }
        if matches!(wanted.get(&source), Some(None)) {
            continue;
        }
        let entry = wanted.entry(source).or_insert_with(|| Some(HashSet::new()));
        if let Some(set) = entry {
            for id_str in &field.allowed_option_ids {
                if let Some(u) = id_of(id_str) {
                    set.insert(u);
                }
            }
        }
    }

    for (source, id_filter) in wanted {
        let loaded = pg_load_record_options(pool, project_uuid, source, id_filter).await?;
        inputs.record_options.insert(source, loaded);
    }

    Ok(inputs)
}

async fn pg_load_record_options(
    pool: &PgPool,
    project_uuid: Uuid,
    source: FormTargetOptionsSource,
    ids: Option<HashSet<Uuid>>,
) -> Result<Vec<FormRecordOption>, PlatformError> {
    if let Some(ref set) = ids {
        if set.is_empty() {
            return Ok(Vec::new());
        }
    }
    let id_vec: Option<Vec<Uuid>> = ids.map(|s| s.into_iter().collect());

    let (table, has_color, filter_archived, order_by) = match source {
        FormTargetOptionsSource::IncidentSeverity => {
            ("IncidentSeverity", true, true, r#""order" ASC, "name" ASC"#)
        }
        FormTargetOptionsSource::AlertSeverity => {
            ("AlertSeverity", true, true, r#""order" ASC, "name" ASC"#)
        }
        FormTargetOptionsSource::Monitor => ("Monitor", false, false, r#""name" ASC"#),
        FormTargetOptionsSource::Label => ("Label", true, true, r#""name" ASC"#),
        FormTargetOptionsSource::StatusPage => ("StatusPage", false, false, r#""name" ASC"#),
    };

    let color_sel = if has_color {
        r#", "color""#
    } else {
        r#", NULL::text AS "color""#
    };
    let archived_where = if filter_archived {
        r#" AND COALESCE("isArchived", FALSE) = FALSE"#
    } else {
        ""
    };

    let rows = if let Some(filter_ids) = id_vec {
        let sql = format!(
            r#"SELECT "_id", "name"{color_sel}
               FROM "{table}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL{archived_where}
                 AND "_id" = ANY($2)
               ORDER BY {order_by}
               LIMIT 1000"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_uuid)
            .bind(&filter_ids)
            .fetch_all(pool)
            .await
            .map_err(failed)?
    } else {
        let sql = format!(
            r#"SELECT "_id", "name"{color_sel}
               FROM "{table}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL{archived_where}
               ORDER BY {order_by}
               LIMIT 1000"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_uuid)
            .fetch_all(pool)
            .await
            .map_err(failed)?
    };

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let id = id_text(row, "_id").map_err(failed)?.to_ascii_lowercase();
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .map_err(failed)?
            .unwrap_or_default();
        let color: Option<String> = row
            .try_get::<Option<String>, _>("color")
            .map_err(failed)?
            .filter(|s| !s.trim().is_empty());
        out.push(FormRecordOption { id, name, color });
    }
    Ok(out)
}

/// Outcome of creating a target record + internal note + `FormSubmission` row.
#[derive(Debug, Clone)]
pub struct CreatedFormSubmission {
    /// `FormSubmission._id`.
    pub submission_id: String,
    /// Created record UUID (`Incident._id` / `ScheduledMaintenance._id` / `Alert._id`).
    pub record_id: String,
    /// Human-readable reference (e.g. `"INC-1"`, `"#1"`).
    pub reference: Option<String>,
    /// Created record title.
    pub title: String,
}

async fn pg_filter_project_ids(
    pool: &PgPool,
    table: &str,
    project_uuid: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Uuid>, PlatformError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        r#"SELECT "_id" FROM "{table}"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#
    );
    let found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_uuid)
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
    let set: HashSet<Uuid> = found.into_iter().collect();
    Ok(ids.iter().copied().filter(|u| set.contains(u)).collect())
}

async fn pg_filter_project_owner_users(
    pool: &PgPool,
    project_uuid: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Uuid>, PlatformError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId" FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = ANY($2)
             AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let set: HashSet<Uuid> = found.into_iter().collect();
    Ok(ids.iter().copied().filter(|u| set.contains(u)).collect())
}

/// Validates target-specific rules and creates the target record (`Incident`,
/// `ScheduledMaintenance`, or `Alert`), its internal note, and the `FormSubmission`
/// row in PostgreSQL (or prepares an in-memory record ID when `pool` is `None`).
pub async fn create_form_target_and_submission(
    pool: Option<&PgPool>,
    form: &FormRecord,
    built: &BuiltPublicForm,
    answers: &Map<String, Value>,
    sorted: &SortedFormAnswers,
    template_name: Option<&str>,
    status_page_id: Option<&str>,
) -> Result<CreatedFormSubmission, PlatformError> {
    let target_type = FormTargetType::from_stored(&form.target_type);
    let settings = form.target_settings.as_ref();

    // Target-specific validation that runs on both PG and in-memory stores.
    let sm_window = if target_type == FormTargetType::ScheduledMaintenance {
        let starts_label = sorted
            .target_field_labels
            .get("startsAt")
            .map(String::as_str)
            .unwrap_or("Starts At");
        let ends_label = sorted
            .target_field_labels
            .get("endsAt")
            .map(String::as_str)
            .unwrap_or("Ends At");
        let starts_at = sorted
            .target_fields
            .get("startsAt")
            .and_then(Value::as_str)
            .and_then(parse_datetime_answer)
            .ok_or_else(|| PlatformError::BadData(format!("{starts_label} is required.")))?;
        let ends_at = sorted
            .target_fields
            .get("endsAt")
            .and_then(Value::as_str)
            .and_then(parse_datetime_answer)
            .ok_or_else(|| PlatformError::BadData(format!("{ends_label} is required.")))?;
        if ends_at <= starts_at {
            return Err(PlatformError::BadData(format!(
                "{ends_label} must be after {starts_label}."
            )));
        }
        Some((starts_at, ends_at))
    } else {
        None
    };

    let note_body = build_form_submission_note(
        &form.title,
        sorted.submitter_name.as_deref(),
        sorted.submitter_email.as_deref(),
        template_name,
        &sorted.note_questions,
    );
    let submission_answers =
        Value::Array(build_submission_answers_array(&built.all_fields, answers));

    let (Some(pool), Some(project_uuid), Some(form_uuid)) =
        (pool, id_of(&form.project_id), id_of(&form.id))
    else {
        let max_len = match target_type {
            FormTargetType::ScheduledMaintenance => FORM_SCHEDULED_MAINTENANCE_TITLE_MAX_LENGTH,
            FormTargetType::Incident => FORM_INCIDENT_TITLE_MAX_LENGTH,
            FormTargetType::Alert => FORM_ALERT_TITLE_MAX_LENGTH,
        };
        let title =
            resolve_submission_title(sorted.target_fields.get("title"), settings, form, max_len);
        let rec_id = Uuid::new_v4().to_string();
        let sub_id = Uuid::new_v4().to_string();
        return Ok(CreatedFormSubmission {
            submission_id: sub_id,
            record_id: rec_id,
            reference: Some("#1".to_string()),
            title,
        });
    };

    let (stored_answers, stored_file_ids) =
        pg_store_submission_files(pool, project_uuid, &built.all_fields, answers).await?;
    let effective_sorted = if stored_file_ids.is_empty() {
        None
    } else {
        Some(sort_form_answers(built, &stored_answers))
    };
    let active_sorted = effective_sorted.as_ref().unwrap_or(sorted);
    let submission_answers = if stored_file_ids.is_empty() {
        submission_answers
    } else {
        Value::Array(build_submission_answers_array(
            &built.all_fields,
            &stored_answers,
        ))
    };

    let created_res = match target_type {
        FormTargetType::Incident => {
            pg_create_incident(pool, project_uuid, form, active_sorted, &note_body).await
        }
        FormTargetType::ScheduledMaintenance => {
            let (starts_at, ends_at) = match sm_window {
                Some(w) => w,
                None => {
                    pg_delete_stored_files(pool, project_uuid, &stored_file_ids).await;
                    return Err(PlatformError::BadData(
                        "Starts At and Ends At are required.".to_string(),
                    ));
                }
            };
            pg_create_scheduled_maintenance(
                pool,
                project_uuid,
                form,
                active_sorted,
                starts_at,
                ends_at,
                &note_body,
            )
            .await
        }
        FormTargetType::Alert => {
            pg_create_alert(pool, project_uuid, form, active_sorted, &note_body).await
        }
    };
    let (record_uuid, reference, title) = match created_res {
        Ok(res) => res,
        Err(err) => {
            pg_delete_stored_files(pool, project_uuid, &stored_file_ids).await;
            return Err(err);
        }
    };

    let submission_uuid = Uuid::new_v4();
    let status_page_uuid = status_page_id.and_then(id_of);
    let (incident_id, sm_id, alert_id) = match target_type {
        FormTargetType::Incident => (Some(record_uuid), None, None),
        FormTargetType::ScheduledMaintenance => (None, Some(record_uuid), None),
        FormTargetType::Alert => (None, None, Some(record_uuid)),
    };
    let submitter_name = sorted.submitter_name.as_deref().map(|s| {
        s.chars()
            .take(FORM_SUBMITTER_NAME_MAX_LENGTH)
            .collect::<String>()
    });
    let submitter_email = sorted.submitter_email.as_deref().map(|s| {
        s.chars()
            .take(FORM_SUBMITTER_EMAIL_MAX_LENGTH)
            .collect::<String>()
    });
    let sub_title: String = title.chars().take(500).collect();

    sqlx::query(
        r#"INSERT INTO "FormSubmission" (
               "_id", "projectId", "formId", "answers", "submitterName", "submitterEmail",
               "targetType", "incidentId", "scheduledMaintenanceId", "alertId",
               "title", "statusPageId", "version", "createdByActorType",
               "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4, $5, $6,
               $7, $8, $9, $10,
               $11, $12, 1, $13,
               NOW(), NOW()
           )"#,
    )
    .bind(submission_uuid)
    .bind(project_uuid)
    .bind(form_uuid)
    .bind(&submission_answers)
    .bind(submitter_name)
    .bind(submitter_email)
    .bind(target_type.as_str())
    .bind(incident_id)
    .bind(sm_id)
    .bind(alert_id)
    .bind(sub_title)
    .bind(status_page_uuid)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    Ok(CreatedFormSubmission {
        submission_id: submission_uuid.to_string(),
        record_id: record_uuid.to_string(),
        reference,
        title,
    })
}

async fn pg_create_incident(
    pool: &PgPool,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
    note_body: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let settings = form.target_settings.as_ref();

    // Load optional IncidentTemplate if configured and valid in this project.
    let template_id = match target_setting_uuid(settings, "incidentTemplateId") {
        Some(tid) => {
            let exists: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "IncidentTemplate"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(tid)
            .bind(project_uuid)
            .fetch_one(pool)
            .await
            .map_err(failed)?;
            exists.then_some(tid)
        }
        None => None,
    };

    let mut tpl_severity: Option<Uuid> = None;
    let mut tpl_state: Option<Uuid> = None;
    let mut tpl_change_monitor_status: Option<Uuid> = None;
    let mut tpl_is_scoped_to_status_pages = false;
    let mut tpl_description: Option<String> = None;
    let mut tpl_custom_fields: Map<String, Value> = Map::new();
    let mut tpl_label_ids: Vec<Uuid> = Vec::new();
    let mut tpl_monitor_ids: Vec<Uuid> = Vec::new();
    let mut tpl_policy_ids: Vec<Uuid> = Vec::new();
    let mut tpl_status_page_ids: Vec<Uuid> = Vec::new();
    let mut tpl_host_ids: Vec<Uuid> = Vec::new();
    let mut tpl_k8s_ids: Vec<Uuid> = Vec::new();
    let mut tpl_docker_ids: Vec<Uuid> = Vec::new();
    let mut tpl_podman_ids: Vec<Uuid> = Vec::new();
    let mut tpl_service_ids: Vec<Uuid> = Vec::new();
    let mut tpl_owner_users: Vec<Uuid> = Vec::new();
    let mut tpl_owner_teams: Vec<Uuid> = Vec::new();

    if let Some(tid) = template_id {
        if let Some(row) = sqlx::query(
            r#"SELECT "incidentSeverityId", "initialIncidentStateId", "changeMonitorStatusToId",
                      COALESCE("isScopedToStatusPages", FALSE) AS "isScopedToStatusPages",
                      "description", "customFields"
               FROM "IncidentTemplate"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(tid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
        {
            tpl_severity = row.try_get("incidentSeverityId").map_err(failed)?;
            tpl_state = row.try_get("initialIncidentStateId").map_err(failed)?;
            tpl_change_monitor_status = row.try_get("changeMonitorStatusToId").map_err(failed)?;
            tpl_is_scoped_to_status_pages = row.try_get("isScopedToStatusPages").map_err(failed)?;
            tpl_description = row
                .try_get::<Option<String>, _>("description")
                .map_err(failed)?
                .filter(|s| !s.is_empty());
            if let Some(Value::Object(cf)) = row
                .try_get::<Option<Value>, _>("customFields")
                .map_err(failed)?
            {
                tpl_custom_fields = cf;
            }
        }
        tpl_label_ids = sqlx::query_scalar(
            r#"SELECT "labelId" FROM "IncidentTemplateLabel" WHERE "incidentTemplateId" = $1"#,
        )
        .bind(tid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_monitor_ids = sqlx::query_scalar(
            r#"SELECT "monitorId" FROM "IncidentTemplateMonitor" WHERE "incidentTemplateId" = $1"#,
        )
        .bind(tid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_policy_ids = sqlx::query_scalar(
            r#"SELECT "onCallDutyPolicyId" FROM "IncidentTemplateOnCallDutyPolicy" WHERE "incidentTemplateId" = $1"#,
        )
        .bind(tid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_status_page_ids = sqlx::query_scalar(
            r#"SELECT "statusPageId" FROM "IncidentTemplateStatusPage" WHERE "incidentTemplateId" = $1"#,
        )
        .bind(tid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_host_ids = sqlx::query_scalar(
            r#"SELECT "hostId" FROM "IncidentTemplateHost" WHERE "incidentTemplateId" = $1"#,
        )
        .bind(tid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_k8s_ids = sqlx::query_scalar(
            r#"SELECT "kubernetesClusterId" FROM "IncidentTemplateKubernetesCluster" WHERE "incidentTemplateId" = $1"#,
        )
        .bind(tid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_docker_ids = sqlx::query_scalar(
            r#"SELECT "dockerHostId" FROM "IncidentTemplateDockerHost" WHERE "incidentTemplateId" = $1"#,
        )
        .bind(tid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_podman_ids = sqlx::query_scalar(
            r#"SELECT "podmanHostId" FROM "IncidentTemplatePodmanHost" WHERE "incidentTemplateId" = $1"#,
        )
        .bind(tid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_service_ids = sqlx::query_scalar(
            r#"SELECT "serviceId" FROM "IncidentTemplateService" WHERE "incidentTemplateId" = $1"#,
        )
        .bind(tid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_owner_users = sqlx::query_scalar(
            r#"SELECT "userId" FROM "IncidentTemplateOwnerUser"
               WHERE "incidentTemplateId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(tid)
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        tpl_owner_teams = sqlx::query_scalar(
            r#"SELECT "teamId" FROM "IncidentTemplateOwnerTeam"
               WHERE "incidentTemplateId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(tid)
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
    }

    // Resolve severity: submitter -> form targetSettings -> incidentTemplate -> 400.
    let answered_sev = answer_uuids(sorted.target_fields.get("incidentSeverityId"))
        .into_iter()
        .next();
    let settings_sev = match target_setting_uuid(settings, "incidentSeverityId") {
        Some(sid) => pg_filter_project_ids(pool, "IncidentSeverity", project_uuid, &[sid])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let valid_tpl_sev = match tpl_severity {
        Some(sid) => pg_filter_project_ids(pool, "IncidentSeverity", project_uuid, &[sid])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let severity_id = answered_sev
        .or(settings_sev)
        .or(valid_tpl_sev)
        .ok_or_else(|| PlatformError::BadData(FORM_NO_SEVERITY_MESSAGE.to_string()))?;

    // Resolve initial incident state: template initialIncidentStateId -> project isCreatedState -> lowest order.
    let valid_tpl_state = match tpl_state {
        Some(st) => pg_filter_project_ids(pool, "IncidentState", project_uuid, &[st])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let state_id = match valid_tpl_state {
        Some(st) => st,
        None => sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id" FROM "IncidentState"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "isCreatedState" DESC, "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
        .ok_or_else(|| {
            PlatformError::BadData("This project has no incident state configured.".to_string())
        })?,
    };

    // Merge custom fields: template defaults first, then submitter/form answers overwrite.
    let mut merged_custom_fields = tpl_custom_fields;
    for (k, v) in &sorted.custom_fields {
        merged_custom_fields.insert(k.clone(), v.clone());
    }

    let title = resolve_submission_title(
        sorted.target_fields.get("title"),
        settings,
        form,
        FORM_INCIDENT_TITLE_MAX_LENGTH,
    );
    let description = sorted
        .target_fields
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or(tpl_description);
    let impact_started_at = sorted
        .target_fields
        .get("impactStartedAt")
        .and_then(Value::as_str)
        .and_then(parse_datetime_answer);

    // Atomically take next incident number.
    let counter_row: Option<(i32, Option<String>)> = sqlx::query_as(
        r#"UPDATE "Project"
           SET "incidentCounter" = CASE
               WHEN COALESCE("incidentCounter", 0) = 0
                 AND "incidentNumbersStartAt" IS NOT NULL
                 AND "incidentNumbersStartAt" > 0
                   THEN "incidentNumbersStartAt"
               ELSE COALESCE("incidentCounter", 0) + 1
           END
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "incidentCounter", "incidentNumberPrefix""#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let (incident_number, prefix) = counter_row.unwrap_or((1, None));
    let number_with_prefix = format_number_with_prefix(prefix.as_deref(), incident_number);

    let valid_change_monitor_status = match tpl_change_monitor_status {
        Some(ms) => pg_filter_project_ids(pool, "MonitorStatus", project_uuid, &[ms])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let final_status_pages =
        pg_filter_project_ids(pool, "StatusPage", project_uuid, &tpl_status_page_ids).await?;
    let is_scoped_to_status_pages = !final_status_pages.is_empty() || tpl_is_scoped_to_status_pages;

    let incident_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "projectId", "title", "description", "slug",
               "createdByUserId", "currentIncidentStateId", "incidentSeverityId",
               "changeMonitorStatusToId",
               "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
               "subscriberNotificationStatusOnIncidentCreated",
               "customFields", "createdIncidentTemplateId",
               "incidentNumber", "incidentNumberWithPrefix",
               "isVisibleOnStatusPage", "isScopedToStatusPages", "isPrivate",
               "declaredAt", "impactStartedAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4, $5,
               NULL, $6, $7,
               $8,
               FALSE, 'Skipped',
               $9, $10,
               $11, $12,
               FALSE, $13, FALSE,
               NOW(), $14,
               1, $15, NOW(), NOW()
           )"#,
    )
    .bind(incident_uuid)
    .bind(project_uuid)
    .bind(&title)
    .bind(&description)
    .bind(slug_of(&title, "incident"))
    .bind(state_id)
    .bind(severity_id)
    .bind(valid_change_monitor_status)
    .bind(Value::Object(merged_custom_fields))
    .bind(template_id.map(|u| u.to_string()))
    .bind(incident_number)
    .bind(&number_with_prefix)
    .bind(is_scoped_to_status_pages)
    .bind(impact_started_at)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    // Record initial state timeline entry.
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" (
               "_id", "projectId", "incidentId", "incidentStateId",
               "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
               "startsAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, FALSE, 'Skipped', NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(incident_uuid)
    .bind(state_id)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    // Attach project-scoped labels, monitors, and on-call policies: the
    // template's list applies ONLY when answers + form targetSettings yield none
    // (`IncidentFormTarget.create` + `IncidentService.onBeforeCreate` template branch).
    let explicit_labels = pg_filter_project_ids(
        pool,
        "Label",
        project_uuid,
        &merge_uuids(
            answer_uuids(sorted.target_fields.get("labels")),
            target_setting_uuids(settings, "labelIds"),
        ),
    )
    .await?;
    let template_labels = if explicit_labels.is_empty() {
        pg_filter_project_ids(pool, "Label", project_uuid, &tpl_label_ids).await?
    } else {
        Vec::new()
    };
    for lid in resolve_template_fallback_ids(explicit_labels, template_labels) {
        sqlx::query(
            r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(lid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let explicit_monitors = pg_filter_project_ids(
        pool,
        "Monitor",
        project_uuid,
        &merge_uuids(
            answer_uuids(sorted.target_fields.get("monitors")),
            target_setting_uuids(settings, "monitorIds"),
        ),
    )
    .await?;
    let template_monitors = if explicit_monitors.is_empty() {
        pg_filter_project_ids(pool, "Monitor", project_uuid, &tpl_monitor_ids).await?
    } else {
        Vec::new()
    };
    for mid in resolve_template_fallback_ids(explicit_monitors, template_monitors) {
        sqlx::query(
            r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(mid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let explicit_policies = pg_filter_project_ids(
        pool,
        "OnCallDutyPolicy",
        project_uuid,
        &target_setting_uuids(settings, "onCallDutyPolicyIds"),
    )
    .await?;
    let template_policies = if explicit_policies.is_empty() {
        pg_filter_project_ids(pool, "OnCallDutyPolicy", project_uuid, &tpl_policy_ids).await?
    } else {
        Vec::new()
    };
    for pid in resolve_template_fallback_ids(explicit_policies, template_policies) {
        sqlx::query(
            r#"INSERT INTO "IncidentOnCallDutyPolicy" ("incidentId", "onCallDutyPolicyId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(pid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for spid in final_status_pages {
        sqlx::query(
            r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(spid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for hid in pg_filter_project_ids(pool, "Host", project_uuid, &tpl_host_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentHost" ("incidentId", "hostId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(hid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    for kid in pg_filter_project_ids(pool, "KubernetesCluster", project_uuid, &tpl_k8s_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(kid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    for did in pg_filter_project_ids(pool, "DockerHost", project_uuid, &tpl_docker_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentDockerHost" ("incidentId", "dockerHostId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(did)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    for phid in pg_filter_project_ids(pool, "PodmanHost", project_uuid, &tpl_podman_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentPodmanHost" ("incidentId", "podmanHostId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(phid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    for sid in pg_filter_project_ids(pool, "Service", project_uuid, &tpl_service_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentService" ("incidentId", "serviceId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(sid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let all_owner_users = merge_uuids(
        target_setting_uuids(settings, "ownerUserIds"),
        tpl_owner_users,
    );
    for uid in pg_filter_project_owner_users(pool, project_uuid, &all_owner_users).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentOwnerUser" (
                   "_id", "projectId", "userId", "incidentId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(uid)
        .bind(incident_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let all_owner_teams = merge_uuids(
        target_setting_uuids(settings, "ownerTeamIds"),
        tpl_owner_teams,
    );
    for tid in pg_filter_project_ids(pool, "Team", project_uuid, &all_owner_teams).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentOwnerTeam" (
                   "_id", "projectId", "teamId", "incidentId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(tid)
        .bind(incident_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    // Add private internal note + any uploaded file question attachments.
    let note_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentInternalNote" (
               "_id", "projectId", "incidentId", "createdByUserId", "note",
               "postedAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, NULL, $4, NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(note_uuid)
    .bind(project_uuid)
    .bind(incident_uuid)
    .bind(note_body)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    for file_id in &sorted.note_attachment_file_ids {
        sqlx::query(
            r#"INSERT INTO "IncidentInternalNoteFile" ("incidentInternalNoteId", "fileId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(note_uuid)
        .bind(*file_id)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    Ok((incident_uuid, Some(number_with_prefix), title))
}

async fn pg_create_scheduled_maintenance(
    pool: &PgPool,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    note_body: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let settings = form.target_settings.as_ref();
    let is_visible = target_setting_bool(settings, "isVisibleOnStatusPage");
    let notify_subscribers = target_setting_bool(settings, "notifySubscribers");

    let state_id = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "ScheduledMaintenanceState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "isScheduledState" DESC, "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?
    .ok_or_else(|| {
        PlatformError::BadData("This project has no scheduled state configured.".to_string())
    })?;

    let title = resolve_submission_title(
        sorted.target_fields.get("title"),
        settings,
        form,
        FORM_SCHEDULED_MAINTENANCE_TITLE_MAX_LENGTH,
    );
    let description = sorted
        .target_fields
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let counter_row: Option<(i32, Option<String>)> = sqlx::query_as(
        r#"UPDATE "Project"
           SET "scheduledMaintenanceCounter" = CASE
               WHEN COALESCE("scheduledMaintenanceCounter", 0) = 0
                 AND "scheduledMaintenanceNumbersStartAt" IS NOT NULL
                 AND "scheduledMaintenanceNumbersStartAt" > 0
                   THEN "scheduledMaintenanceNumbersStartAt"
               ELSE COALESCE("scheduledMaintenanceCounter", 0) + 1
           END
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "scheduledMaintenanceCounter", "scheduledMaintenanceNumberPrefix""#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let (sm_number, prefix) = counter_row.unwrap_or((1, None));
    let number_with_prefix = format_number_with_prefix(prefix.as_deref(), sm_number);
    let notif_status = if notify_subscribers {
        "Pending"
    } else {
        "Skipped"
    };

    let sm_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" (
               "_id", "projectId", "title", "description", "slug",
               "createdByUserId", "currentScheduledMaintenanceStateId",
               "startsAt", "endsAt",
               "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
               "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
               "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
               "subscriberNotificationStatusOnEventScheduled",
               "customFields", "scheduledMaintenanceNumber",
               "scheduledMaintenanceNumberWithPrefix", "isVisibleOnStatusPage",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4, $5,
               NULL, $6,
               $7, $8,
               $9, $9, $9,
               $10,
               $11, $12,
               $13, $14,
               1, $15, NOW(), NOW()
           )"#,
    )
    .bind(sm_uuid)
    .bind(project_uuid)
    .bind(&title)
    .bind(&description)
    .bind(slug_of(&title, "scheduled-maintenance"))
    .bind(state_id)
    .bind(starts_at)
    .bind(ends_at)
    .bind(notify_subscribers)
    .bind(notif_status)
    .bind(Value::Object(sorted.custom_fields.clone()))
    .bind(sm_number)
    .bind(&number_with_prefix)
    .bind(is_visible)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceStateTimeline" (
               "_id", "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId",
               "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
               "startsAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, $5, $6, NOW(), 1, $7, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(sm_uuid)
    .bind(state_id)
    .bind(notify_subscribers)
    .bind(notif_status)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    let all_monitors = merge_uuids(
        answer_uuids(sorted.target_fields.get("monitors")),
        target_setting_uuids(settings, "monitorIds"),
    );
    for mid in pg_filter_project_ids(pool, "Monitor", project_uuid, &all_monitors).await? {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(sm_uuid)
        .bind(mid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let all_pages = merge_uuids(
        answer_uuids(sorted.target_fields.get("statusPages")),
        target_setting_uuids(settings, "statusPageIds"),
    );
    for spid in pg_filter_project_ids(pool, "StatusPage", project_uuid, &all_pages).await? {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(sm_uuid)
        .bind(spid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let all_labels = merge_uuids(
        answer_uuids(sorted.target_fields.get("labels")),
        target_setting_uuids(settings, "labelIds"),
    );
    for lid in pg_filter_project_ids(pool, "Label", project_uuid, &all_labels).await? {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceLabel" ("scheduledMaintenanceId", "labelId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(sm_uuid)
        .bind(lid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for uid in pg_filter_project_owner_users(
        pool,
        project_uuid,
        &target_setting_uuids(settings, "ownerUserIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceOwnerUser" (
                   "_id", "projectId", "userId", "scheduledMaintenanceId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(uid)
        .bind(sm_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for tid in pg_filter_project_ids(
        pool,
        "Team",
        project_uuid,
        &target_setting_uuids(settings, "ownerTeamIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceOwnerTeam" (
                   "_id", "projectId", "teamId", "scheduledMaintenanceId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(tid)
        .bind(sm_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let note_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceInternalNote" (
               "_id", "projectId", "scheduledMaintenanceId", "createdByUserId", "note",
               "postedAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, NULL, $4, NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(note_uuid)
    .bind(project_uuid)
    .bind(sm_uuid)
    .bind(note_body)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    for file_id in &sorted.note_attachment_file_ids {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceInternalNoteFile" ("scheduledMaintenanceInternalNoteId", "fileId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(note_uuid)
        .bind(*file_id)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    Ok((sm_uuid, Some(number_with_prefix), title))
}

async fn pg_create_alert(
    pool: &PgPool,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
    note_body: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let settings = form.target_settings.as_ref();
    let answered_sev = answer_uuids(sorted.target_fields.get("alertSeverityId"))
        .into_iter()
        .next();
    let settings_sev = match target_setting_uuid(settings, "alertSeverityId") {
        Some(sid) => pg_filter_project_ids(pool, "AlertSeverity", project_uuid, &[sid])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let severity_id = answered_sev
        .or(settings_sev)
        .ok_or_else(|| PlatformError::BadData(FORM_NO_ALERT_SEVERITY_MESSAGE.to_string()))?;

    let state_id = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "isCreatedState" DESC, "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?
    .ok_or_else(|| {
        PlatformError::BadData("This project has no alert state configured.".to_string())
    })?;

    let title = resolve_submission_title(
        sorted.target_fields.get("title"),
        settings,
        form,
        FORM_ALERT_TITLE_MAX_LENGTH,
    );
    let description = sorted
        .target_fields
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let monitor_id = answer_uuids(sorted.target_fields.get("monitor"))
        .into_iter()
        .next()
        .or_else(|| target_setting_uuid(settings, "monitorId"));
    let valid_monitor_id = match monitor_id {
        Some(mid) => pg_filter_project_ids(pool, "Monitor", project_uuid, &[mid])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let impact_started_at = sorted
        .target_fields
        .get("impactStartedAt")
        .and_then(Value::as_str)
        .and_then(parse_datetime_answer);

    let counter_row: Option<(i32, Option<String>)> = sqlx::query_as(
        r#"UPDATE "Project"
           SET "alertCounter" = CASE
               WHEN COALESCE("alertCounter", 0) = 0
                 AND "alertNumbersStartAt" IS NOT NULL
                 AND "alertNumbersStartAt" > 0
                   THEN "alertNumbersStartAt"
               ELSE COALESCE("alertCounter", 0) + 1
           END
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "alertCounter", "alertNumberPrefix""#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let (alert_number, prefix) = counter_row.unwrap_or((1, None));
    let number_with_prefix = format_number_with_prefix(prefix.as_deref(), alert_number);

    let alert_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "projectId", "title", "description",
               "createdByUserId", "monitorId", "currentAlertStateId", "alertSeverityId",
               "customFields", "alertNumber", "alertNumberWithPrefix",
               "isPrivate", "impactStartedAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4,
               NULL, $5, $6, $7,
               $8, $9, $10,
               FALSE, $11,
               1, $12, NOW(), NOW()
           )"#,
    )
    .bind(alert_uuid)
    .bind(project_uuid)
    .bind(&title)
    .bind(&description)
    .bind(valid_monitor_id)
    .bind(state_id)
    .bind(severity_id)
    .bind(Value::Object(sorted.custom_fields.clone()))
    .bind(alert_number)
    .bind(&number_with_prefix)
    .bind(impact_started_at)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    sqlx::query(
        r#"INSERT INTO "AlertStateTimeline" (
               "_id", "projectId", "alertId", "alertStateId",
               "startsAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(alert_uuid)
    .bind(state_id)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    let all_labels = merge_uuids(
        answer_uuids(sorted.target_fields.get("labels")),
        target_setting_uuids(settings, "labelIds"),
    );
    for lid in pg_filter_project_ids(pool, "Label", project_uuid, &all_labels).await? {
        sqlx::query(
            r#"INSERT INTO "AlertLabel" ("alertId", "labelId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(alert_uuid)
        .bind(lid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for pid in pg_filter_project_ids(
        pool,
        "OnCallDutyPolicy",
        project_uuid,
        &target_setting_uuids(settings, "onCallDutyPolicyIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "AlertOnCallDutyPolicy" ("alertId", "onCallDutyPolicyId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(alert_uuid)
        .bind(pid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for uid in pg_filter_project_owner_users(
        pool,
        project_uuid,
        &target_setting_uuids(settings, "ownerUserIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "AlertOwnerUser" (
                   "_id", "projectId", "userId", "alertId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(uid)
        .bind(alert_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for tid in pg_filter_project_ids(
        pool,
        "Team",
        project_uuid,
        &target_setting_uuids(settings, "ownerTeamIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "AlertOwnerTeam" (
                   "_id", "projectId", "teamId", "alertId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(tid)
        .bind(alert_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let note_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertInternalNote" (
               "_id", "projectId", "alertId", "createdByUserId", "note",
               "postedAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, NULL, $4, NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(note_uuid)
    .bind(project_uuid)
    .bind(alert_uuid)
    .bind(note_body)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    for file_id in &sorted.note_attachment_file_ids {
        sqlx::query(
            r#"INSERT INTO "AlertInternalNoteFile" ("alertInternalNoteId", "fileId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(note_uuid)
        .bind(*file_id)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    Ok((alert_uuid, Some(number_with_prefix), title))
}

#[cfg(test)]
mod tests {
    use super::resolve_template_fallback_ids;
    use uuid::Uuid;

    #[test]
    fn template_fallback_ids_only_apply_when_explicit_ids_are_empty() {
        let settings_label = Uuid::new_v4();
        let template_label = Uuid::new_v4();

        // Regression test for E2E `Forms.spec.ts:1377`: when `targetSettings` (or form
        // answers) already supply usable label/monitor/policy IDs, the IncidentTemplate's
        // IDs must NOT be merged in on top of them.
        assert_eq!(
            resolve_template_fallback_ids(vec![settings_label], vec![template_label]),
            vec![settings_label]
        );

        // When neither answers nor targetSettings supply any usable ID, template IDs apply.
        assert_eq!(
            resolve_template_fallback_ids(Vec::new(), vec![template_label]),
            vec![template_label]
        );
    }
}
