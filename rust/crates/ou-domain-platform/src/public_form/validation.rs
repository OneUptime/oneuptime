//! Public form answer cleaning, visibility evaluation, and submission validation.

use super::builder::*;
use super::files::{check_form_file, form_file_size};
use super::*;
use chrono::{DateTime, NaiveDate, Utc};
use ou_model_hooks::wave4_defaults_and_checks::value_refusal;
use serde_json::{Map, Value};
use std::collections::HashSet;

// ============================================================================
// Answer Cleaning & Validation (`FormPublic.ts`)
// ============================================================================

pub(crate) fn clean_single_line_answer(raw: &str) -> String {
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

/// A Markdown or multi-line answer (`cleanMultiLineAnswer`): blank lines before the text and white
/// space after it are dropped, but the first line keeps its own indentation, which may start a
/// code block.
pub(super) fn clean_multi_line_answer(raw: &str) -> String {
    let text: String = raw.chars().filter(|&c| c != '\0').collect();
    let blank_start = text.len() - ou_config::js::trim_start(&text).len();
    let first_line = text[..blank_start]
        .rfind('\n')
        .map_or(0, |line_break| line_break + 1);
    ou_config::js::trim_end(&text[first_line..]).to_string()
}

pub(super) fn clean_scalar_answer(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\0')
        .collect::<String>()
        .trim()
        .to_string()
}

pub(crate) fn is_whole_email_address(raw: &str) -> bool {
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
    // Matches `isFormFieldVisible` in `packages/Common/Types/Form/FormField.ts`:
    // an object (such as a single File answer) is non-empty, `false` counts as empty,
    // and `equals` / `not-equals` compare trimmed, lowercased text (including inside lists).
    let is_empty = match val {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(Value::Array(arr)) => arr.is_empty(),
        Some(Value::Bool(_)) | Some(Value::Number(_)) | Some(Value::Object(_)) => false,
    };

    if cond.operator == "is-not-empty" {
        return !is_empty && val != Some(&Value::Bool(false));
    }
    if cond.operator == "is-empty" {
        return is_empty || val == Some(&Value::Bool(false));
    }

    let expected = cond.value.as_deref().unwrap_or("").trim().to_lowercase();
    let matches_value = |candidate: Option<&Value>| -> bool {
        match candidate {
            None | Some(Value::Null) => expected.is_empty(),
            Some(Value::Bool(b)) => b.to_string() == expected,
            Some(Value::Number(n)) => n.to_string().to_lowercase() == expected,
            Some(Value::String(s)) => s.trim().to_lowercase() == expected,
            Some(Value::Object(_)) | Some(Value::Array(_)) => false,
        }
    };

    let is_equal = match val {
        Some(Value::Array(arr)) => arr.iter().any(|item| matches_value(Some(item))),
        other => matches_value(other),
    };

    match cond.operator.as_str() {
        "equals" => is_equal,
        "not-equals" => !is_equal,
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
            if ou_config::js::utf16_len(text) > max_len {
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
                errors.push(value_refusal(label, "a number", &cleaned));
                None
            }
        },
        "Date" => {
            let is_date = |text: &&str| {
                NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
                    || DateTime::parse_from_rfc3339(text).is_ok()
            };
            let Some(date) = cleaned.as_str().filter(is_date) else {
                errors.push(value_refusal(label, "a date", &cleaned));
                return None;
            };
            Some(Value::String(date.to_string()))
        }
        "DateTime" => {
            let is_moment = |text: &&str| parse_datetime_answer(text).is_some();
            let Some(moment) = cleaned.as_str().filter(is_moment) else {
                errors.push(value_refusal(label, "a date and time", &cleaned));
                return None;
            };
            Some(Value::String(moment.to_string()))
        }
        _ => None,
    }
}

/// A file question's answer (`validateFileAnswer`): one file for a File question, a list of at
/// most [`FORM_FILE_QUESTION_MAX_FILES`] for a Multiple files one (or one on its own), each checked
/// by [`check_form_file`]. A list is counted before anything reads its entries.
pub(super) fn validate_file_answer(
    field: &PublicFormField,
    raw: &Value,
    errors: &mut Vec<String>,
) -> Option<Value> {
    let label = &field.label;
    let is_multiple = field.field_type == "MultipleFiles";
    let entries: &[Value] = match raw {
        Value::Null => &[],
        Value::String(text) if text.is_empty() => &[],
        Value::Array(files) if is_multiple || files.is_empty() => files,
        Value::Array(_) => {
            errors.push(format!("{label} takes one file."));
            return None;
        }
        file => std::slice::from_ref(file),
    };
    if entries.is_empty() {
        if field.is_required {
            errors.push(format!("{label} is required."));
        }
        return None;
    }
    if entries.len() > FORM_FILE_QUESTION_MAX_FILES {
        errors.push(format!(
            "{label} takes at most {FORM_FILE_QUESTION_MAX_FILES} files."
        ));
        return None;
    }
    match entries
        .iter()
        .map(|entry| check_form_file(label, entry))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(files) if is_multiple => Some(Value::Array(files)),
        Ok(files) => files.into_iter().next(),
        Err(problem) => {
            errors.push(problem);
            None
        }
    }
}

/// What somebody following a request writes to the team: text, files, or both.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FollowUpReply {
    /// Markdown, as they wrote it.
    pub(crate) message: String,
    /// The files sent with it, each checked by [`check_form_file`].
    pub(crate) files: Vec<Value>,
}

/// Reads the `answers` of a message to a request (`FormFollowUp.readReply`), its text and files
/// checked as a form's own Markdown and Multiple files questions are. Nothing else in `answers`
/// is read. Otherwise everything that is wrong with it, or that it holds neither.
pub(crate) fn read_follow_up_reply(answers: Option<&Value>) -> Result<FollowUpReply, String> {
    let mut errors = Vec::new();
    let mut read = |id: &str, label: &str, field_type: &str| {
        let field = PublicFormField {
            id: id.to_string(),
            label: label.to_string(),
            field_type: field_type.to_string(),
            is_required: false,
            help_text: None,
            options: None,
            max_length: None,
            is_file_field: field_type == "MultipleFiles",
            default_value: None,
            is_hidden: false,
            visible_when: None,
        };
        let answer = answers.and_then(|answers| answers.get(id));
        validate_one_answer(&field, answer.unwrap_or(&Value::Null), &mut errors)
    };
    let message = match read("message", "Message", "Markdown") {
        Some(Value::String(message)) => message,
        _ => String::new(),
    };
    let files = match read("files", "Files", "MultipleFiles") {
        Some(Value::Array(files)) => files,
        _ => Vec::new(),
    };
    if !errors.is_empty() {
        return Err(errors.join(" "));
    }
    if message.is_empty() && files.is_empty() {
        return Err("Write a message, or attach a file.".to_string());
    }
    Ok(FollowUpReply { message, files })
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
            if let Some(raw) = raw_answers.get(&field.id) {
                if !is_value_empty(raw) {
                    tracing::warn!(
                        field_id = %field.id,
                        "Public form submission included an answer for a hidden conditional field; dropping it"
                    );
                }
            }
            continue;
        }
        let raw = raw_answers.get(&field.id).unwrap_or(&Value::Null);
        if let Some(valid) = validate_one_answer(field, raw, &mut errors) {
            accepted.insert(field.id.clone(), valid);
        }
    }

    let files: Vec<&Value> = fields
        .iter()
        .filter(|field| field.is_file_field)
        .filter_map(|field| accepted.get(&field.id))
        .flat_map(|answer| match answer {
            Value::Array(files) => files.as_slice(),
            file => std::slice::from_ref(file),
        })
        .collect();
    let file_bytes: usize = files.iter().map(|file| form_file_size(file)).sum();
    if files.len() > FORM_SUBMISSION_MAX_FILES {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHAPE: &str =
        "Files takes a file chosen on the form, with its name, its type and its contents.";
    const TYPE: &str = "Files takes PDF, Office and OpenDocument files, pictures, text, CSV, JSON, ZIP or PCAP files.";
    const CONTENT: &str =
        "A file in Files does not hold what its type says. Upload the file as it was saved.";

    /// "hello", as a file sent with a message, with what `changes` says changed or added. A null
    /// takes a key away.
    fn file(changes: Value) -> Value {
        let mut file = json!({ "name": "a.txt", "fileType": "text/plain", "data": "aGVsbG8=" });
        if let (Some(file), Value::Object(changes)) = (file.as_object_mut(), changes) {
            for (key, value) in changes {
                if value.is_null() {
                    file.remove(&key);
                } else {
                    file.insert(key, value);
                }
            }
        }
        file
    }

    fn read_files(files: Value) -> Result<Vec<Value>, String> {
        read_follow_up_reply(Some(&json!({ "message": "See", "files": files })))
            .map(|reply| reply.files)
    }

    /// Node's `FormFollowUp.readReply`, run on the same answers, refuses each with these words.
    #[test]
    fn a_message_takes_only_files_it_carries_itself() {
        let stored = "11111111-2222-4333-8444-555555555555";
        for files in [
            json!([{ "fileId": stored }]),
            json!([{ "fileId": stored }, { "fileId": stored }]),
            json!([{ "fileId": stored, "name": "a.txt", "fileType": "text/plain", "size": 5 }]),
            json!([file(json!({})), { "fileId": stored }]),
            json!(stored),
            json!([stored]),
            json!([[file(json!({}))]]),
            json!(" "),
            json!(5),
            json!(true),
            json!(false),
            json!(0),
            json!([file(json!({ "name": "" }))]),
            json!([file(json!({ "name": "a/" }))]),
            json!([file(json!({ "name": 5 }))]),
            json!([file(json!({ "name": null }))]),
            json!([file(json!({ "fileType": null }))]),
            json!([file(json!({ "data": null }))]),
            json!([file(json!({ "data": "%%%%" }))]),
            json!([file(json!({ "data": "aGVsbG8" }))]),
            json!([file(json!({ "data": "data:text/plain;base64,aGVsbG8=" }))]),
        ] {
            assert_eq!(read_files(files.clone()), Err(SHAPE.to_string()), "{files}");
        }
        for (files, refusal) in [
            (json!([file(json!({ "fileType": "text/html" }))]), TYPE),
            (json!([file(json!({ "fileType": "image/svg+xml" }))]), TYPE),
            (
                json!([file(json!({ "fileType": "application/octet-stream" }))]),
                TYPE,
            ),
            (
                json!([file(json!({ "fileType": "text/plain; charset=utf-8" }))]),
                TYPE,
            ),
            // The first that is wrong is the one named.
            (
                json!([
                    file(json!({ "fileType": "text/html", "data": "%" })),
                    file(json!({ "data": "" }))
                ]),
                TYPE,
            ),
            (
                json!([file(json!({ "data": "" }))]),
                "A file in Files is empty.",
            ),
            (
                json!([file(json!({ "fileType": "application/pdf" }))]),
                CONTENT,
            ),
            // A program under a text's type.
            (json!([file(json!({ "data": "f0VMRgIBAQA=" }))]), CONTENT),
            (json!(vec![1; 11]), "Files takes at most 10 files."),
        ] {
            assert_eq!(
                read_files(files.clone()),
                Err(refusal.to_string()),
                "{files}"
            );
        }

        let kept = json!({ "name": "a.txt", "fileType": "text/plain", "data": "aGVsbG8=" });
        for files in [
            json!([file(json!({}))]),
            json!(file(json!({}))),
            json!([file(
                json!({ "name": "C:\\fakepath\\a.txt", "fileType": " TEXT/PLAIN " })
            )]),
            // Beside its own contents, whatever else an entry says is not read.
            json!([file(
                json!({ "fileId": stored, "isPublic": true, "size": 1 })
            )]),
        ] {
            assert_eq!(read_files(files.clone()), Ok(vec![kept.clone()]), "{files}");
        }
        assert_eq!(
            read_files(json!(vec![file(json!({})); 10])).map(|files| files.len()),
            Ok(10)
        );
        for none in [json!(null), json!(""), json!([])] {
            assert_eq!(read_files(none), Ok(Vec::new()));
        }
    }

    #[test]
    fn a_file_is_measured_before_it_is_read() {
        // Ten megabytes and a byte in base64, and as much that is no base64 at all.
        let too_long = FORM_FILE_MAX_SIZE_IN_BYTES.div_ceil(3) * 4 + 4;
        for data in ["A".repeat(too_long), "%".repeat(too_long)] {
            assert_eq!(
                read_files(json!([file(json!({ "data": data }))])),
                Err("Each file in Files can be at most 10 MB.".to_string())
            );
        }
    }

    #[test]
    fn a_message_is_text_or_files_and_its_problems_are_named_together() {
        let read = |answers: Value| read_follow_up_reply(Some(&answers));
        let message = |text: &str| {
            Ok(FollowUpReply {
                message: text.to_string(),
                files: Vec::new(),
            })
        };
        assert_eq!(read(json!({ "message": "a" })), message("a"));
        assert_eq!(
            read(json!({ "message": "\n \n    code\n\n" })),
            message("    code")
        );
        let nothing = Err("Write a message, or attach a file.".to_string());
        assert_eq!(read_follow_up_reply(None), nothing);
        for empty in [
            json!({}),
            json!(null),
            json!("text"),
            json!([{ "message": "a" }]),
            json!({ "message": " \n\t", "files": [] }),
            json!({ "message": [] }),
        ] {
            assert_eq!(read(empty.clone()), nothing, "{empty}");
        }
        let too_long = "Message cannot be more than 10000 characters.";
        for (answers, refusal) in [
            (json!({ "message": 5 }), "Message must be text.".to_string()),
            (
                json!({ "message": {} }),
                "Message takes one answer, not an object.".to_string(),
            ),
            (
                json!({ "message": "x".repeat(10_001) }),
                too_long.to_string(),
            ),
            // Counted as JavaScript counts: two for a character outside the first plane.
            (
                json!({ "message": "\u{1f600}".repeat(5_001) }),
                too_long.to_string(),
            ),
            (
                json!({ "message": "x".repeat(10_001), "files": [{}] }),
                format!("{too_long} {SHAPE}"),
            ),
        ] {
            assert_eq!(read(answers), Err(refusal));
        }
        assert!(read(json!({ "message": "\u{1f600}".repeat(5_000) })).is_ok());
    }

    #[derive(serde::Deserialize)]
    struct VisibilityParityCase {
        name: String,
        operator: String,
        expected: Option<String>,
        answer: Option<Value>,
        #[serde(default)]
        missing: bool,
        visible: bool,
    }

    #[test]
    fn is_form_field_visible_matches_shared_ui_parity_fixture() -> Result<(), String> {
        let raw = include_str!(
            "../../../../../packages/Common/Tests/Types/Form/FormFieldVisibilityParity.json"
        );
        let cases: Vec<VisibilityParityCase> =
            serde_json::from_str(raw).map_err(|e| format!("parse parity fixture: {e}"))?;
        assert!(cases.len() > 20);

        for case in cases {
            let mut answers = Map::new();
            if !case.missing {
                answers.insert("trigger".to_string(), case.answer.unwrap_or(Value::Null));
            }
            let field = PublicFormField {
                id: "dependent".to_string(),
                label: "Dependent".to_string(),
                field_type: "Text".to_string(),
                is_required: false,
                help_text: None,
                options: None,
                max_length: None,
                is_file_field: false,
                default_value: None,
                is_hidden: false,
                visible_when: Some(FormFieldVisibilityCondition {
                    field_id: "trigger".to_string(),
                    operator: case.operator.clone(),
                    value: case.expected.clone(),
                }),
            };
            assert_eq!(
                is_form_field_visible(&field, &answers),
                case.visible,
                "case '{}' failed",
                case.name
            );
        }
        Ok(())
    }

    #[test]
    fn conditional_submission_keeps_case_insensitive_and_file_triggered_answers(
    ) -> Result<(), String> {
        let make_field =
            |id: &str,
             label: &str,
             field_type: &str,
             is_required: bool,
             cond: Option<FormFieldVisibilityCondition>| PublicFormField {
                id: id.to_string(),
                label: label.to_string(),
                field_type: field_type.to_string(),
                is_required,
                help_text: None,
                options: None,
                max_length: None,
                is_file_field: matches!(field_type, "File" | "MultipleFiles"),
                default_value: None,
                is_hidden: false,
                visible_when: cond,
            };

        // Case 1: equals "yes" with visitor typing "Yes" -> required customer number kept & enforced.
        let fields_case = vec![
            make_field("cust", "Are you a customer?", "Text", true, None),
            make_field(
                "no",
                "Your customer number",
                "Text",
                true,
                Some(FormFieldVisibilityCondition {
                    field_id: "cust".to_string(),
                    operator: "equals".to_string(),
                    value: Some("yes".to_string()),
                }),
            ),
            make_field(
                "why_not",
                "Why not?",
                "Text",
                true,
                Some(FormFieldVisibilityCondition {
                    field_id: "cust".to_string(),
                    operator: "not-equals".to_string(),
                    value: Some("yes".to_string()),
                }),
            ),
        ];

        let accepted = validate_form_submission(
            &fields_case,
            &json!({ "answers": { "cust": "Yes", "no": "C-1234" } }),
        )?;
        assert_eq!(accepted.get("cust"), Some(&json!("Yes")));
        assert_eq!(accepted.get("no"), Some(&json!("C-1234")));
        assert!(!accepted.contains_key("why_not"));

        let missing_req =
            validate_form_submission(&fields_case, &json!({ "answers": { "cust": "Yes" } }));
        assert_eq!(
            missing_req,
            Err("Your customer number is required.".to_string())
        );

        // Case 2: File question with a single file object -> is-not-empty shows description,
        // is-empty hides the required fallback question.
        let fields_file = vec![
            make_field("shot", "Screenshot", "File", false, None),
            make_field(
                "what",
                "What does it show?",
                "Text",
                false,
                Some(FormFieldVisibilityCondition {
                    field_id: "shot".to_string(),
                    operator: "is-not-empty".to_string(),
                    value: None,
                }),
            ),
            make_field(
                "why_no_shot",
                "Why is there no screenshot?",
                "Text",
                true,
                Some(FormFieldVisibilityCondition {
                    field_id: "shot".to_string(),
                    operator: "is-empty".to_string(),
                    value: None,
                }),
            ),
        ];

        let accepted_file = validate_form_submission(
            &fields_file,
            &json!({
                "answers": {
                    "shot": file(json!({})),
                    "what": "The red error box"
                }
            }),
        )?;
        assert!(accepted_file.contains_key("shot"));
        assert_eq!(accepted_file.get("what"), Some(&json!("The red error box")));
        assert!(!accepted_file.contains_key("why_no_shot"));

        Ok(())
    }
}
