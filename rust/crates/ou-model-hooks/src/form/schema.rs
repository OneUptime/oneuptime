//! Form target types, target-field and setting metadata tables, and default field templates.

use super::validate_fields::normalize_uuid_value;
use super::*;
use ou_db_pg::DbError;
use serde_json::{json, Map, Value};
use uuid::Uuid;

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

    /// The kind of record in a sentence: "an incident".
    pub const fn noun_with_article(self) -> &'static str {
        match self {
            Self::Incident => "an incident",
            Self::Alert => "an alert",
            Self::ScheduledMaintenance => "a maintenance event",
        }
    }

    pub(super) const fn target_table_name(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    pub(super) const fn permission_prefix(self) -> &'static str {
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

    pub(super) const fn title_max_length(self) -> usize {
        match self {
            Self::Incident | Self::Alert => 500,
            Self::ScheduledMaintenance => 100,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TargetFieldDef {
    pub(super) key: &'static str,
    pub(super) title: &'static str,
    pub(super) default_label: &'static str,
    pub(super) default_help_text: Option<&'static str>,
    /// The table whose records a question on this field offers.
    pub(super) offers: Option<&'static str>,
    pub(super) must_choose_options: bool,
    pub(super) is_required_by_target: bool,
    pub(super) has_default: bool,
}

const INCIDENT_TARGET_FIELDS: &[TargetFieldDef] = &[
    TargetFieldDef {
        key: "title",
        title: "Title",
        default_label: "Title",
        default_help_text: Some("A short summary of what is wrong."),
        offers: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "description",
        title: "Description",
        default_label: "Description",
        default_help_text: Some("What happened, who is affected and what you have tried."),
        offers: None,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
    TargetFieldDef {
        key: "incidentSeverityId",
        title: "Severity",
        default_label: "Severity",
        default_help_text: None,
        offers: Some("IncidentSeverity"),
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "monitors",
        title: "Monitors",
        default_label: "Affected Monitors",
        default_help_text: None,
        offers: Some("Monitor"),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "labels",
        title: "Labels",
        default_label: "Labels",
        default_help_text: None,
        offers: Some("Label"),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "impactStartedAt",
        title: "Impact Started At",
        default_label: "When did it start?",
        default_help_text: None,
        offers: None,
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
        offers: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "description",
        title: "Description",
        default_label: "Description",
        default_help_text: Some("What you noticed, where, and since when."),
        offers: None,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
    TargetFieldDef {
        key: "alertSeverityId",
        title: "Severity",
        default_label: "Severity",
        default_help_text: None,
        offers: Some("AlertSeverity"),
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "monitor",
        title: "Monitor",
        default_label: "Affected Monitor",
        default_help_text: None,
        offers: Some("Monitor"),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "labels",
        title: "Labels",
        default_label: "Labels",
        default_help_text: None,
        offers: Some("Label"),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "impactStartedAt",
        title: "Impact Started At",
        default_label: "When did it start?",
        default_help_text: None,
        offers: None,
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
        offers: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: true,
    },
    TargetFieldDef {
        key: "description",
        title: "Description",
        default_label: "Description",
        default_help_text: Some("What will change, and what people should expect."),
        offers: None,
        must_choose_options: false,
        is_required_by_target: false,
        has_default: false,
    },
    TargetFieldDef {
        key: "startsAt",
        title: "Starts At",
        default_label: "Starts At",
        default_help_text: None,
        offers: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: false,
    },
    TargetFieldDef {
        key: "endsAt",
        title: "Ends At",
        default_label: "Ends At",
        default_help_text: None,
        offers: None,
        must_choose_options: false,
        is_required_by_target: true,
        has_default: false,
    },
    TargetFieldDef {
        key: "monitors",
        title: "Monitors",
        default_label: "Affected Monitors",
        default_help_text: None,
        offers: Some("Monitor"),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "statusPages",
        title: "Status Pages",
        default_label: "Status Pages",
        default_help_text: None,
        offers: Some("StatusPage"),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
    TargetFieldDef {
        key: "labels",
        title: "Labels",
        default_label: "Labels",
        default_help_text: None,
        offers: Some("Label"),
        must_choose_options: true,
        is_required_by_target: false,
        has_default: true,
    },
];

pub(super) fn target_fields(target_type: FormTargetType) -> &'static [TargetFieldDef] {
    match target_type {
        FormTargetType::Incident => INCIDENT_TARGET_FIELDS,
        FormTargetType::Alert => ALERT_TARGET_FIELDS,
        FormTargetType::ScheduledMaintenance => SCHEDULED_MAINTENANCE_TARGET_FIELDS,
    }
}

pub(super) fn find_target_field(
    target_type: FormTargetType,
    key: &str,
) -> Option<&'static TargetFieldDef> {
    target_fields(target_type).iter().find(|def| def.key == key)
}

#[derive(Debug, Clone, Copy)]
pub(super) enum SettingKind {
    Title,
    /// One record of a table.
    Id(&'static str),
    /// A list of records of a table.
    Ids(&'static str),
    Boolean,
    Url,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SettingDef {
    pub(super) key: &'static str,
    pub(super) title: &'static str,
    pub(super) kind: SettingKind,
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
        kind: SettingKind::Id("IncidentSeverity"),
    },
    SettingDef {
        key: "incidentTemplateId",
        title: "Incident Template",
        kind: SettingKind::Id("IncidentTemplate"),
    },
    SettingDef {
        key: "monitorIds",
        title: "Monitors",
        kind: SettingKind::Ids("Monitor"),
    },
    SettingDef {
        key: "labelIds",
        title: "Labels",
        kind: SettingKind::Ids("Label"),
    },
    SettingDef {
        key: "onCallDutyPolicyIds",
        title: "On-Call Policies",
        kind: SettingKind::Ids("OnCallDutyPolicy"),
    },
    SettingDef {
        key: "ownerUserIds",
        title: "Owner Users",
        kind: SettingKind::Ids("User"),
    },
    SettingDef {
        key: "ownerTeamIds",
        title: "Owner Teams",
        kind: SettingKind::Ids("Team"),
    },
    SettingDef {
        key: "webhookUrl",
        title: "Webhook URL",
        kind: SettingKind::Url,
    },
    SettingDef {
        key: "triggerWorkflowId",
        title: "Trigger Workflow",
        kind: SettingKind::Id("Workflow"),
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
        kind: SettingKind::Ids("Monitor"),
    },
    SettingDef {
        key: "statusPageIds",
        title: "Status Pages",
        kind: SettingKind::Ids("StatusPage"),
    },
    SettingDef {
        key: "labelIds",
        title: "Labels",
        kind: SettingKind::Ids("Label"),
    },
    SettingDef {
        key: "ownerUserIds",
        title: "Owner Users",
        kind: SettingKind::Ids("User"),
    },
    SettingDef {
        key: "ownerTeamIds",
        title: "Owner Teams",
        kind: SettingKind::Ids("Team"),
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
        kind: SettingKind::Id("Workflow"),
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
        kind: SettingKind::Id("AlertSeverity"),
    },
    SettingDef {
        key: "alertStateId",
        title: "Initial State",
        kind: SettingKind::Id("AlertState"),
    },
    SettingDef {
        key: "monitorId",
        title: "Monitor",
        kind: SettingKind::Id("Monitor"),
    },
    SettingDef {
        key: "labelIds",
        title: "Labels",
        kind: SettingKind::Ids("Label"),
    },
    SettingDef {
        key: "onCallDutyPolicyIds",
        title: "On-Call Policies",
        kind: SettingKind::Ids("OnCallDutyPolicy"),
    },
    SettingDef {
        key: "ownerUserIds",
        title: "Owner Users",
        kind: SettingKind::Ids("User"),
    },
    SettingDef {
        key: "ownerTeamIds",
        title: "Owner Teams",
        kind: SettingKind::Ids("Team"),
    },
    SettingDef {
        key: "webhookUrl",
        title: "Webhook URL",
        kind: SettingKind::Url,
    },
    SettingDef {
        key: "triggerWorkflowId",
        title: "Trigger Workflow",
        kind: SettingKind::Id("Workflow"),
    },
];

pub(super) fn target_settings_defs(target_type: FormTargetType) -> &'static [SettingDef] {
    match target_type {
        FormTargetType::Incident => INCIDENT_SETTINGS,
        FormTargetType::Alert => ALERT_SETTINGS,
        FormTargetType::ScheduledMaintenance => SCHEDULED_MAINTENANCE_SETTINGS,
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BrandingImageDef {
    pub(super) id_column: &'static str,
    pub(super) relation_column: &'static str,
    pub(super) name: &'static str,
    pub(super) allowed_types: &'static [&'static str],
    pub(super) max_bytes: usize,
    pub(super) type_message: &'static str,
    pub(super) too_large_message: &'static str,
    pub(super) not_found_message: &'static str,
}

pub(super) const BRANDING_IMAGES: &[BrandingImageDef] = &[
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
pub(super) struct BrandingCheckForm {
    pub(super) project_id: Option<String>,
    pub(super) logo_file_id: Option<String>,
    pub(super) favicon_file_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct FileFacts {
    pub(super) file_type: String,
    pub(super) size: usize,
    pub(super) project_id: Option<String>,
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
