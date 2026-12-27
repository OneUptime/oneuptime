//! Submission answers, record creation, and PostgreSQL form loaders.

use super::builder::*;
use super::targets::*;
use super::validation::*;
use super::*;
use crate::node_rows::LIMIT_PER_PROJECT;
use crate::pg_store::{failed, id_of, id_text, SYSTEM_ACTOR};
use crate::state::FormRecord;
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::{PgService, Slug};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// Submission Answers
// ============================================================================

pub(super) fn option_label(field: &PublicFormField, value: &Value) -> String {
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
    /// The answers to the form's own questions, for the private note.
    pub note_questions: Vec<FormNoteAnswer>,
    /// Stored `File._id` UUIDs for the form's own file questions, attached to the internal note.
    pub note_attachment_file_ids: Vec<Uuid>,
}

pub(super) fn collect_stored_file_ids(value: &Value, out: &mut Vec<Uuid>) {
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
                sorted.note_questions.push(FormNoteAnswer {
                    label: label.clone(),
                    display_value: format_answer_display_value(field, val),
                    format: FormNoteAnswerFormat::of(field_type),
                });
            }
        }
    }
    sorted
}

// ============================================================================
// Target Settings Helpers
// ============================================================================

pub(crate) fn target_setting_string(settings: Option<&Value>, key: &str) -> Option<String> {
    settings
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

pub(super) fn extract_uuid_value(val: &Value) -> Option<Uuid> {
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

pub(crate) fn target_setting_uuid(settings: Option<&Value>, key: &str) -> Option<Uuid> {
    settings
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(extract_uuid_value)
}

pub(super) fn target_setting_uuids(settings: Option<&Value>, key: &str) -> Vec<Uuid> {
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

pub(super) fn target_setting_bool(settings: Option<&Value>, key: &str) -> bool {
    settings
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(super) fn answer_uuids(val: Option<&Value>) -> Vec<Uuid> {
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

pub(super) fn merge_uuids(first: Vec<Uuid>, second: Vec<Uuid>) -> Vec<Uuid> {
    let mut out = first;
    for u in second {
        if !out.contains(&u) {
            out.push(u);
        }
    }
    out
}

pub(super) fn default_option_values_for_form(form: &FormRecord) -> HashMap<String, String> {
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

pub(super) fn resolve_submission_title(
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

pub(super) fn format_number_with_prefix(prefix: Option<&str>, number: i32) -> String {
    match prefix.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!("{p}{number}"),
        None => format!("#{number}"),
    }
}

pub(super) fn slug_of(name: &str, fallback: &str) -> String {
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
/// values for `form` from PostgreSQL (`FormService.buildPublicFormFor`). A record that is named in
/// `answers`, or in those of a template of the form, is looked up by its id when the list of
/// options ends before it.
pub async fn pg_load_form_build_inputs(
    pool: Option<&PgPool>,
    form: &FormRecord,
    answers: Option<&Value>,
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
               LIMIT {LIMIT_PER_PROJECT}"#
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

    let templates = read_form_templates(form.templates.as_ref());
    let mut answers: Vec<_> = answers.and_then(Value::as_object).into_iter().collect();
    answers.extend(templates.iter().map(|template| &template.answers));

    // Per option source: None means load all rows, Some(set) means load only those IDs.
    let mut wanted: BTreeMap<FormTargetOptionsSource, Option<HashSet<Uuid>>> = BTreeMap::new();
    let mut named: BTreeMap<FormTargetOptionsSource, HashSet<Uuid>> = BTreeMap::new();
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
        let answered = answers.iter().filter_map(|answers| answers.get(&field.id));
        let ids = answered.flat_map(records_named);
        named.entry(source).or_default().extend(ids);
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
        let mut loaded = pg_load_record_options(pool, project_uuid, source, id_filter).await?;
        // Only a full list can lack a record that an answer names.
        if loaded.len() >= LIMIT_PER_PROJECT as usize {
            let mut missing = named.remove(&source).unwrap_or_default();
            for listed in &loaded {
                if let Some(id) = id_of(&listed.id) {
                    missing.remove(&id);
                }
            }
            loaded.extend(pg_load_record_options(pool, project_uuid, source, Some(missing)).await?);
        }
        inputs.record_options.insert(source, loaded);
    }

    Ok(inputs)
}

/// The records that `answer` names by their ids: the one it chose, or each of those it chose.
fn records_named(answer: &Value) -> Vec<Uuid> {
    let choices = match answer {
        Value::Array(choices) => choices.as_slice(),
        choice => std::slice::from_ref(choice),
    };
    let texts = choices.iter().filter_map(Value::as_str);
    texts
        .filter_map(|text| id_of(&clean_scalar_answer(text)))
        .collect()
}

pub(super) async fn pg_load_record_options(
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

    let (table, has_color, filter_archived) = match source {
        FormTargetOptionsSource::IncidentSeverity => ("IncidentSeverity", true, true),
        FormTargetOptionsSource::AlertSeverity => ("AlertSeverity", true, true),
        FormTargetOptionsSource::Monitor => ("Monitor", false, false),
        FormTargetOptionsSource::Label => ("Label", true, true),
        FormTargetOptionsSource::StatusPage => ("StatusPage", false, false),
    };
    let order_by = match source {
        FormTargetOptionsSource::IncidentSeverity | FormTargetOptionsSource::AlertSeverity => {
            in_list_order(table)
        }
        _ => r#""name" ASC"#.to_string(),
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
               LIMIT {LIMIT_PER_PROJECT}"#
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
               LIMIT {LIMIT_PER_PROJECT}"#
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
    /// `FormSubmission._id`; `None` when its row could not be written. The record stands all the
    /// same.
    pub submission_id: Option<String>,
    /// Created record UUID (`Incident._id` / `ScheduledMaintenance._id` / `Alert._id`).
    pub record_id: String,
    /// Human-readable reference (e.g. `"INC-1"`, `"#1"`).
    pub reference: Option<String>,
    /// Created record title.
    pub title: String,
}

pub(super) async fn pg_filter_project_ids(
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

pub(super) async fn pg_filter_project_owner_users(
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

/// When a maintenance starts and ends.
type MaintenanceWindow = (DateTime<Utc>, DateTime<Utc>);

/// The window of the maintenance a submission asks for (`ScheduledMaintenanceFormTarget`'s
/// `prepare`), or why it cannot be scheduled so; `None` for a form that creates something else.
pub(crate) fn read_maintenance_window(
    target_type: FormTargetType,
    sorted: &SortedFormAnswers,
) -> Result<Option<MaintenanceWindow>, PlatformError> {
    if target_type != FormTargetType::ScheduledMaintenance {
        return Ok(None);
    }
    let read = |key: &str, default_label: &'static str| {
        let label = sorted
            .target_field_labels
            .get(key)
            .map_or(default_label, String::as_str);
        sorted
            .target_fields
            .get(key)
            .and_then(Value::as_str)
            .and_then(parse_datetime_answer)
            .map(|at| (label, at))
            .ok_or_else(|| PlatformError::BadData(format!("{label} is required.")))
    };
    let (starts_label, starts_at) = read("startsAt", "Starts At")?;
    let (ends_label, ends_at) = read("endsAt", "Ends At")?;
    if ends_at <= starts_at {
        return Err(PlatformError::BadData(format!(
            "{ends_label} must be after {starts_label}."
        )));
    }
    Ok(Some((starts_at, ends_at)))
}

/// Validates target-specific rules and creates the target record (`Incident`,
/// `ScheduledMaintenance`, or `Alert`), its internal note, and the `FormSubmission`
/// row in PostgreSQL (or prepares an in-memory record ID when `pool` is `None`).
///
/// The answers to file questions name files that are stored already
/// (`store_submission_files`).
pub async fn create_form_target_and_submission(
    pool: Option<&PgPool>,
    form: &FormRecord,
    built: &BuiltPublicForm,
    answers: &Map<String, Value>,
    sorted: &SortedFormAnswers,
    template_name: Option<&str>,
    status_page_id: Option<&str>,
) -> Result<CreatedFormSubmission, PlatformError> {
    create_form_target_and_submission_with_service(
        pool,
        None,
        FormTargetSubmissionInput {
            form,
            built,
            answers,
            sorted,
            template_name,
            status_page_id,
        },
    )
    .await
}

/// Inputs for [`create_form_target_and_submission_with_service`].
#[derive(Debug, Clone, Copy)]
pub struct FormTargetSubmissionInput<'a> {
    /// Form definition being submitted.
    pub form: &'a FormRecord,
    /// Built public form schema.
    pub built: &'a BuiltPublicForm,
    /// Validated submission answers.
    pub answers: &'a Map<String, Value>,
    /// Sorted submission answers by target/custom/submitter/note destination.
    pub sorted: &'a SortedFormAnswers,
    /// Selected form template display name, if any.
    pub template_name: Option<&'a str>,
    /// Status page ID when submitted through an embedded status page form.
    pub status_page_id: Option<&'a str>,
}

/// The record a submission created, and what its `FormSubmission` row keeps of both.
struct SubmissionRecord<'a> {
    project_uuid: Uuid,
    form_uuid: Uuid,
    target_type: FormTargetType,
    record_uuid: Uuid,
    title: &'a str,
    answers: &'a Value,
}

/// Keeps a submission with the record it created (`FormService.recordSubmission`), and answers its
/// row's id.
async fn pg_record_submission(
    pool: &PgPool,
    input: &FormTargetSubmissionInput<'_>,
    record: SubmissionRecord<'_>,
) -> Result<Uuid, sqlx::Error> {
    let submission_uuid = Uuid::new_v4();
    let target = |target_type: FormTargetType| {
        (record.target_type == target_type).then_some(record.record_uuid)
    };
    let cut = |text: &str, length: usize| text.chars().take(length).collect::<String>();
    let sorted = input.sorted;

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
    .bind(record.project_uuid)
    .bind(record.form_uuid)
    .bind(record.answers)
    .bind(
        sorted
            .submitter_name
            .as_deref()
            .map(|name| cut(name, FORM_SUBMITTER_NAME_MAX_LENGTH)),
    )
    .bind(
        sorted
            .submitter_email
            .as_deref()
            .map(|email| cut(email, FORM_SUBMITTER_EMAIL_MAX_LENGTH)),
    )
    .bind(record.target_type.as_str())
    .bind(target(FormTargetType::Incident))
    .bind(target(FormTargetType::ScheduledMaintenance))
    .bind(target(FormTargetType::Alert))
    .bind(cut(record.title, 500))
    .bind(input.status_page_id.and_then(id_of))
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(submission_uuid)
}

/// Same as [`create_form_target_and_submission`], routing target record and initial
/// internal note creation through `service` (`PgService::create_with`) when present so
/// all `Incident`, `Alert`, and `ScheduledMaintenance` model hooks execute (`#16561`).
///
/// An error means there is no record, so that the files the submission stored can go. Once the
/// record exists nothing fails the submission: its note and its `FormSubmission` row are written
/// as well as they can be, as somebody told that it failed would send it, and page on-call, again.
pub async fn create_form_target_and_submission_with_service(
    pool: Option<&PgPool>,
    service: Option<&PgService>,
    input: FormTargetSubmissionInput<'_>,
) -> Result<CreatedFormSubmission, PlatformError> {
    let FormTargetSubmissionInput {
        form,
        built,
        answers,
        sorted,
        template_name,
        ..
    } = input;
    let target_type = FormTargetType::from_stored(&form.target_type);
    let settings = form.target_settings.as_ref();

    let maintenance_window = read_maintenance_window(target_type, sorted)?;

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
            submission_id: Some(sub_id),
            record_id: rec_id,
            reference: Some("#1".to_string()),
            title,
        });
    };

    let (record_uuid, reference, title) = if let Some(window) = maintenance_window {
        pg_create_scheduled_maintenance(
            pool,
            service,
            project_uuid,
            form,
            sorted,
            window,
            &note_body,
        )
        .await?
    } else if target_type == FormTargetType::Alert {
        pg_create_alert(pool, service, project_uuid, form, sorted, &note_body).await?
    } else {
        pg_create_incident(pool, service, project_uuid, form, sorted, &note_body).await?
    };

    let record = SubmissionRecord {
        project_uuid,
        form_uuid,
        target_type,
        record_uuid,
        title: &title,
        answers: &submission_answers,
    };
    let submission_id = match pg_record_submission(pool, &input, record).await {
        Ok(submission_uuid) => Some(submission_uuid.to_string()),
        Err(error) => {
            tracing::error!(
                form_id = %form.id,
                record_id = %record_uuid,
                %error,
                "Could not keep a form's submission. The record it created stands."
            );
            None
        }
    };

    Ok(CreatedFormSubmission {
        submission_id,
        record_id: record_uuid.to_string(),
        reference,
        title,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submission_title_prefix_and_slug_helpers_cover_fallbacks() {
        let mut form = FormRecord {
            title: "Outage Form".to_string(),
            ..FormRecord::default()
        };
        assert_eq!(
            resolve_submission_title(Some(&json!("  Custom Title  ")), None, &form, 50),
            "Custom Title"
        );
        assert_eq!(
            resolve_submission_title(
                None,
                Some(&json!({"defaultTitle": "From Setting"})),
                &form,
                50
            ),
            "From Setting"
        );
        assert_eq!(
            resolve_submission_title(None, None, &form, 50),
            "Outage Form"
        );
        form.title = "   ".to_string();
        assert_eq!(
            resolve_submission_title(None, None, &form, 50),
            "Form Submission"
        );

        assert_eq!(format_number_with_prefix(Some("INC-"), 42), "INC-42");
        assert_eq!(format_number_with_prefix(None, 7), "#7");
        assert_eq!(format_number_with_prefix(Some("  "), 8), "#8");

        assert!(!slug_of("DB Failover", "fallback").is_empty());
        assert!(!slug_of("   ", "fallback").is_empty());
    }

    #[tokio::test]
    async fn pg_load_form_build_inputs_covers_alert_and_maintenance_custom_fields_and_allowed_ids(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let label_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Form Inputs Proj', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("fip-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'P1', $3, '#ff0000', NOW(), NOW())"#,
        )
        .bind(label_id)
        .bind(project_id)
        .bind(format!("lbl-{}", label_id.simple()))
        .execute(&pool)
        .await?;

        for (target_type, cf_table) in [
            ("Alert", "AlertCustomField"),
            ("ScheduledMaintenance", "ScheduledMaintenanceCustomField"),
        ] {
            let cf_id = Uuid::new_v4();
            let sql = format!(
                r#"INSERT INTO "{cf_table}" ("_id", "version", "projectId", "name", "customFieldType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, 'Customer Tier', 'Text', NOW(), NOW())"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(cf_id)
                .bind(project_id)
                .execute(&pool)
                .await?;

            let form = FormRecord {
                id: Uuid::new_v4().to_string(),
                project_id: project_id.to_string(),
                target_type: target_type.to_string(),
                fields: vec![
                    json!({
                        "id": "f-cf",
                        "label": "Tier",
                        "source": "TargetCustomField",
                        "customFieldId": cf_id.to_string()
                    }),
                    json!({
                        "id": "f-lbl",
                        "label": "Labels",
                        "source": "TargetField",
                        "targetField": "labels",
                        "allowedOptionIds": [label_id.to_string()]
                    }),
                ],
                ..FormRecord::default()
            };
            let loaded = pg_load_form_build_inputs(Some(&pool), &form, None).await?;
            assert_eq!(loaded.custom_fields.len(), 1);
            assert!(loaded
                .record_options
                .get(&FormTargetOptionsSource::Label)
                .is_some_and(|opts| opts.len() == 1));
        }

        // No pool -> returns defaults cleanly without touching DB.
        let empty = pg_load_form_build_inputs(None, &FormRecord::default(), None).await?;
        assert!(empty.custom_fields.is_empty());
        Ok(())
    }
}
