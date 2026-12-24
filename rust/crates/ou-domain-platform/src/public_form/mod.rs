//! Legacy-parity public form schema builder, answer validator, submission note
//! formatter, and PostgreSQL target creation (`FormPublic`, `FormField`,
//! `FormTemplate`, `FormBranding`, `FormTargetCatalog`, `FormRecordOptions`,
//! `IncidentFormTarget`, `ScheduledMaintenanceFormTarget`, `AlertFormTarget`,
//! `FormSubmissionAnswer`, and `FormSubmissionNote`).

mod builder;
mod file_content;
mod files;
mod note;
mod saved_templates;
mod submission;
mod targets;
#[cfg(test)]
mod tests;
mod validation;

pub use builder::*;
pub(crate) use files::{
    delete_stored_form_files, store_form_files, store_submission_files, FormFileToStore,
    StoredFormFile, FORM_SUBMIT_FAILED_MESSAGE,
};
pub(crate) use note::{
    build_form_follow_up_note, check_stored_title_fits, neutralize_form_answers,
};
pub use note::{build_form_submission_note, FormNoteAnswer, FormNoteAnswerFormat};
pub use saved_templates::register_form_template_hooks;
pub use submission::*;
pub(crate) use targets::{
    check_target_severity, pg_create_target_internal_note, TargetInternalNoteInput,
};
pub use validation::*;
pub(crate) use validation::{clean_single_line_answer, is_whole_email_address};

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Exact 400 error when a submission is not JSON or lacks `"data"` (`FORM_SUBMISSION_BODY_MESSAGE`).
pub const FORM_SUBMISSION_BODY_MESSAGE: &str =
    "The request must be a JSON object holding the form's answers in \"data\".";

/// Exact 400 error when `captchaToken` is not a string.
pub const FORM_CAPTCHA_TOKEN_MESSAGE: &str = "The verification token must be text.";

/// Exact 400 error when `captchaToken` exceeds its max length.
pub const FORM_CAPTCHA_TOKEN_TOO_LONG_MESSAGE: &str = "The verification token is too long.";

/// Maximum length of a captcha token (`FORM_CAPTCHA_TOKEN_MAX_LENGTH`): far past any that hCaptcha
/// hands out, which are a few thousand characters long.
pub const FORM_CAPTCHA_TOKEN_MAX_LENGTH: usize = 16_384;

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
pub(super) const FORM_MULTI_SELECT_MAX_CHOICES: usize = 50;

/// Maximum logo file size in bytes (`FORM_LOGO_MAX_BYTES`).
pub(super) const FORM_LOGO_MAX_BYTES: usize = 512 * 1024;

/// Maximum favicon file size in bytes (`FORM_FAVICON_MAX_BYTES`).
pub(super) const FORM_FAVICON_MAX_BYTES: usize = 128 * 1024;

/// Maximum file attachment size in bytes (`FORM_FILE_MAX_SIZE_IN_BYTES`).
pub(super) const FORM_FILE_MAX_SIZE_IN_BYTES: usize = 10 * 1024 * 1024;

/// Maximum files on a `MultipleFiles` question (`FORM_FILE_QUESTION_MAX_FILES`, a custom
/// field's `CUSTOM_FIELD_MAX_FILES`), and with one message to a request.
pub(super) const FORM_FILE_QUESTION_MAX_FILES: usize = 10;

/// Maximum total files in one submission (`FORM_SUBMISSION_MAX_FILES`).
pub(super) const FORM_SUBMISSION_MAX_FILES: usize = 10;

/// Maximum total file bytes in one submission (`FORM_SUBMISSION_FILES_MAX_TOTAL_SIZE_IN_BYTES`).
pub(super) const FORM_SUBMISSION_FILES_MAX_TOTAL_SIZE_IN_BYTES: usize = 20 * 1024 * 1024;

pub(super) const FORM_LOGO_IMAGE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/svg+xml",
];

pub(super) const FORM_FAVICON_IMAGE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/svg+xml",
    "image/x-icon",
    "image/vnd.microsoft.icon",
];

/// The kinds of file a form takes, as a file custom field does (`CUSTOM_FIELD_FILE_TYPES`):
/// documents, pictures, text and data, archives and packet captures. Each is checked by what the
/// file holds as well (`file_content`).
pub(super) const CUSTOM_FIELD_FILE_MIME_TYPES: &[&str] = &[
    "application/pdf",
    "application/msword",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.oasis.opendocument.text",
    "application/rtf",
    "application/vnd.ms-excel",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.oasis.opendocument.presentation",
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/tiff",
    "image/avif",
    "image/heic",
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/json",
    "application/zip",
    "application/vnd.tcpdump.pcap",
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

pub(super) const INCIDENT_TARGET_FIELDS: &[FormTargetFieldDef] = &[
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

pub(super) const ALERT_TARGET_FIELDS: &[FormTargetFieldDef] = &[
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

pub(super) const SCHEDULED_MAINTENANCE_TARGET_FIELDS: &[FormTargetFieldDef] = &[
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
    pub(super) fn to_public_json(&self) -> Value {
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
