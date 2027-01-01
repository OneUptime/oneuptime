//! Hooks and validators for `Form` (Node's `FormService`), split into schema definitions
//! (`schema`), field validation (`validate_fields`), target-settings/templates/IP validation
//! (`validate_settings`), the records a form names (`project_references`), and `ModelHooks`
//! (`hooks`).

mod hooks;
mod project_references;
mod schema;
#[cfg(test)]
mod tests;
mod validate_fields;
mod validate_settings;

pub(crate) use hooks::FormHooks;
pub use schema::{assert_valid_share_key, get_default_form_fields, FormTargetType};
pub use validate_fields::validate_form_fields;
pub use validate_settings::{
    describe_form_template, validate_form_ip_allowlist, validate_form_target_settings,
    validate_form_templates, validate_page_ip_allowlist,
};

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
    "Put one IPv4 or IPv6 address, or one IPv4 or IPv6 range (such as 10.0.0.0/8 or 2001:db8::/32), on each line.";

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
