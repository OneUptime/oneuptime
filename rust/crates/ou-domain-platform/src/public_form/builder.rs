//! Form schema, template, and option builders.

use super::*;
use crate::state::FormRecord;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

pub(super) fn is_valid_form_field_id(raw: &str) -> bool {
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

pub(super) fn is_valid_uuid_str(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() == 36
        && trimmed
            .char_indices()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) == (c == '-'))
        && Uuid::parse_str(trimmed).is_ok()
}

pub(super) fn normalize_field_type(raw: Option<&str>) -> &'static str {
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

pub(super) fn is_choice_type(field_type: &str) -> bool {
    matches!(field_type, "Dropdown" | "MultiSelectDropdown")
}

pub(super) fn is_text_type(field_type: &str) -> bool {
    matches!(field_type, "Text" | "LongText" | "Markdown")
}

pub(super) fn is_file_type(field_type: &str) -> bool {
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

pub(super) fn to_record_options(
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

pub(super) fn question_asked_for_template(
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

pub(super) fn fields_for_template(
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

pub(super) fn get_form_template_answers(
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

pub(super) fn keep_offered_choices(field: &PublicFormField, answer: &Value) -> Value {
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

pub(super) fn format_branding_image(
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

    insert_form_branding(&mut public_obj, form);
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

/// Writes `logo`, `logoAltText`, and `favicon` branding fields onto `obj`
/// matching Node's `FormService.getFollowUpBranding` and `FormPublic`.
pub(crate) fn insert_form_branding(obj: &mut Map<String, Value>, form: &FormRecord) {
    if let Some(logo) = format_branding_image(
        form.branding_logo.as_ref(),
        FORM_LOGO_IMAGE_TYPES,
        FORM_LOGO_MAX_BYTES,
    ) {
        obj.insert("logo".to_string(), logo);
        if let Some(alt) = form
            .logo_alt_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            obj.insert(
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
        obj.insert("favicon".to_string(), favicon);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_form_builder_options_and_template_visibility_cover_edge_branches() {
        let recs = vec![
            FormRecordOption {
                id: "11111111-1111-1111-1111-111111111111".to_string(),
                name: "Allowed".to_string(),
                color: Some("#00ff00".to_string()),
            },
            FormRecordOption {
                id: "22222222-2222-2222-2222-222222222222".to_string(),
                name: "FilteredOut".to_string(),
                color: None,
            },
        ];
        assert!(to_record_options(&recs, &[], true).is_empty());
        let filtered = to_record_options(
            &recs,
            &["11111111-1111-1111-1111-111111111111".to_string()],
            true,
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].label, "Allowed");

        assert_eq!(
            question_asked_for_template(false, true, true, Some("Hidden")),
            (true, true)
        );
        assert_eq!(
            question_asked_for_template(false, false, false, Some("Required")),
            (true, true)
        );
        assert_eq!(
            question_asked_for_template(true, false, false, Some("Optional")),
            (true, false)
        );
        assert_eq!(
            question_asked_for_template(true, false, false, Some("Hidden")),
            (false, false)
        );
        assert_eq!(
            question_asked_for_template(true, true, false, None),
            (false, false)
        );

        // Build form with mixed string/object/invalid options + template hiding/making optional + branding logo/favicon.
        let form = FormRecord {
            id: "33333333-3333-3333-3333-333333333333".to_string(),
            project_id: "44444444-4444-4444-4444-444444444444".to_string(),
            share_key: "sk-1".to_string(),
            title: "Support".to_string(),
            description: "Desc".to_string(),
            fields: vec![
                json!({
                    "id": "f-select",
                    "source": "Question",
                    "label": "Priority",
                    "type": "Dropdown",
                    "isRequired": true,
                    "dropdownOptions": r#"["Low", {"value": "high", "label": "High"}, 123]"#
                }),
                json!({
                    "id": "f-hidden",
                    "source": "Question",
                    "label": "Internal",
                    "type": "ShortText",
                    "isHidden": false
                }),
            ],
            templates: Some(json!([
                {
                    "id": "tpl-1",
                    "name": "Quick Report",
                    "fieldSettings": {
                        "f-select": "Optional",
                        "f-hidden": "Hidden"
                    },
                    "answers": {
                        "f-hidden": "auto-val"
                    }
                }
            ])),
            branding_logo: Some(("image/png".to_string(), vec![1u8, 2, 3])),
            branding_favicon: Some(("image/x-icon".to_string(), vec![4u8, 5])),
            logo_alt_text: Some("Acme Logo".to_string()),
            enable_follow_ups: true,
            ..FormRecord::default()
        };
        let built = build_public_form(&form, &FormBuildInputs::default(), false);
        let q_for_tpl = get_form_questions_for_template(&built, Some("tpl-1"));
        assert_eq!(q_for_tpl.asked.len(), 1);
        assert!(!q_for_tpl.asked[0].is_required);
        assert_eq!(q_for_tpl.answered_by_template.len(), 1);
        let hidden_ans =
            resolve_hidden_template_answers(&built, Some("tpl-1"), &q_for_tpl.answered_by_template);
        assert_eq!(hidden_ans.get("f-hidden"), Some(&json!("auto-val")));
        assert!(resolve_hidden_template_answers(&built, None, &[]).is_empty());
        assert!(resolve_hidden_template_answers(&built, Some("missing"), &[]).is_empty());
    }
}
