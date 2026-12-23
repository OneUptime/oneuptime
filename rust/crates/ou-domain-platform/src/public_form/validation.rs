//! Public form answer cleaning, visibility evaluation, and submission validation.

use super::builder::*;
use super::*;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

// ============================================================================
// Answer Cleaning & Validation (`FormPublic.ts`)
// ============================================================================

pub(super) fn clean_single_line_answer(raw: &str) -> String {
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

pub(super) fn clean_multi_line_answer(raw: &str) -> String {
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

pub(super) fn clean_scalar_answer(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\0')
        .collect::<String>()
        .trim()
        .to_string()
}

pub(super) fn is_whole_email_address(raw: &str) -> bool {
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

pub(super) fn is_value_empty(val: &Value) -> bool {
    match val {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(arr) => arr.is_empty(),
        _ => false,
    }
}

pub(super) fn clean_answer(field: &PublicFormField, raw: &Value) -> Value {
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

pub(super) fn find_option<'a>(
    field: &'a PublicFormField,
    val: &Value,
) -> Option<&'a PublicFormFieldOption> {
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

pub(super) fn is_form_field_visible(
    field: &PublicFormField,
    raw_answers: &Map<String, Value>,
) -> bool {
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

pub(super) fn validate_one_answer(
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

pub(super) fn validate_file_answer(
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
        if obj.get("fileId").is_some_and(|v| !v.is_null()) {
            errors.push(format!(
                "{label} cannot reference an existing fileId; upload the file contents directly."
            ));
            return None;
        }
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

/// Validates public follow-up reply file attachments (`FormFollowUp.readReply`, `A5-T3-03`),
/// enforcing `CUSTOM_FIELD_FILE_MIME_TYPES`, non-empty decoded base64, `<= 10 MB` per file,
/// `<= 20 MB` total, and strictly forbidding caller-supplied `fileId`.
pub fn validate_follow_up_reply_files(
    raw_files: &[&Value],
    max_files: usize,
) -> Result<Vec<Value>, String> {
    if raw_files.is_empty() {
        return Ok(Vec::new());
    }
    if raw_files.len() > max_files {
        return Err(format!("Attach at most {max_files} files per message."));
    }
    let synthetic_field = PublicFormField {
        id: "files".to_string(),
        label: "Attachments".to_string(),
        field_type: "MultipleFiles".to_string(),
        is_required: false,
        help_text: None,
        options: None,
        max_length: None,
        is_file_field: true,
        default_value: None,
        is_hidden: false,
        visible_when: None,
    };
    let raw_arr = Value::Array(raw_files.iter().map(|v| (*v).clone()).collect());
    let mut errors = Vec::new();
    let validated = validate_file_answer(&synthetic_field, &raw_arr, &mut errors);
    if !errors.is_empty() {
        return Err(errors.join(" "));
    }
    let Some(Value::Array(files)) = validated else {
        return Err(
            "Attachments must be uploaded files with a name, allowed fileType, and base64 data."
                .to_string(),
        );
    };
    let mut total_bytes: usize = 0;
    for file in &files {
        if let Some(data_str) = file.get("data").and_then(Value::as_str) {
            if let Ok(decoded) = BASE64_STANDARD.decode(data_str) {
                total_bytes = total_bytes.saturating_add(decoded.len());
            }
        }
    }
    if total_bytes > FORM_SUBMISSION_FILES_MAX_TOTAL_SIZE_IN_BYTES {
        return Err("The files of a reply can be at most 20 MB together.".to_string());
    }
    Ok(files)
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
