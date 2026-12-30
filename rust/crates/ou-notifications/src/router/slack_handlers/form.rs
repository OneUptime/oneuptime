//! The forms OneUptime opens in Slack: how their fields are drawn, and what a sent one holds.
//!
//! A field is a block with a name, which its element has too: Slack sends its value, and shows
//! what is wrong with it, by both.

use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_markdown::{cut_to_length, fit_text_to_length};
use serde_json::{json, Map, Value};

use crate::chat_create::ChoiceList;
use crate::chat_reader::Row;

/// The longest a choice's text may be.
const MAX_OPTION_LENGTH: usize = 75;

/// The most choices one list takes. A longer one is cut into groups.
const MAX_OPTIONS: usize = 100;

/// The longest text under a field.
const MAX_HINT_LENGTH: usize = 2_000;

/// What is wrong with a sent form: the field, and what it says under it.
pub(super) type Problems = Vec<(&'static str, String)>;

pub(crate) fn plain(text: &str) -> Value {
    json!({ "type": "plain_text", "text": text })
}

/// A choice of a list.
pub(crate) fn option(label: &str, value: &str) -> Value {
    let label = fit_text_to_length(label, MAX_OPTION_LENGTH, "…");
    json!({ "text": plain(&label), "value": value })
}

/// A field, around the element that is filled in.
pub(super) fn input(
    name: &str,
    label: &str,
    hint: Option<&str>,
    is_optional: bool,
    mut element: Value,
) -> Value {
    element["action_id"] = json!(name);
    let mut field = json!({
        "type": "input",
        "block_id": name,
        "optional": is_optional,
        "label": plain(label),
        "element": element,
    });
    if let Some(hint) = hint {
        field["hint"] = plain(&fit_text_to_length(hint, MAX_HINT_LENGTH, "…"));
    }
    field
}

/// What is typed: a line, or a text of several.
pub(super) fn text_box(placeholder: &str, is_multiline: bool) -> Value {
    json!({
        "type": "plain_text_input",
        "multiline": is_multiline,
        "placeholder": plain(placeholder),
    })
}

/// The same, at most `max_length` long and starting with `text`.
pub(super) fn text_box_of(
    placeholder: &str,
    is_multiline: bool,
    max_length: usize,
    text: &str,
) -> Value {
    let mut element = text_box(placeholder, is_multiline);
    element["max_length"] = json!(max_length);
    if !text.is_empty() {
        element["initial_value"] = json!(cut_to_length(text, max_length));
    }
    element
}

/// A list to pick from, one choice or several. Slack takes one with choices only, and a long one
/// only in groups.
pub(super) fn select(takes_several: bool, placeholder: &str, options: &[Value]) -> Value {
    let kind = if takes_several {
        "multi_static_select"
    } else {
        "static_select"
    };
    let mut element = json!({ "type": kind, "placeholder": plain(placeholder) });
    if options.len() <= MAX_OPTIONS {
        element["options"] = json!(options);
    } else {
        let groups = options.chunks(MAX_OPTIONS).enumerate();
        let groups = groups.map(|(index, options)| {
            let before = index * MAX_OPTIONS;
            let label = format!("{} to {}", before + 1, before + options.len());
            json!({ "label": plain(&label), "options": options })
        });
        element["option_groups"] = groups.collect();
    }
    element
}

/// A field whose choices are all in the form.
#[derive(Debug, Clone, Copy)]
pub(super) struct Menu<'a> {
    pub(super) name: &'a str,
    pub(super) label: &'a str,
    pub(super) placeholder: &'a str,
    pub(super) hint: Option<&'a str>,
    /// Whether more than one may be picked.
    pub(super) takes_several: bool,
    pub(super) is_optional: bool,
}

impl Menu<'_> {
    /// The field with these choices. None without any, which Slack refuses.
    pub(super) fn of(self, list: &ChoiceList) -> Option<Value> {
        if list.choices.is_empty() {
            return None;
        }
        let options: Vec<Value> = list
            .choices
            .iter()
            .map(|choice| option(&choice.label, &choice.id.to_string()))
            .collect();
        let element = select(self.takes_several, self.placeholder, &options);
        Some(input(
            self.name,
            self.label,
            self.hint,
            self.is_optional,
            element,
        ))
    }
}

/// A form. `metadata` is what it carries beside its fields.
pub(super) fn modal(
    callback_id: &str,
    title: &str,
    submit: &str,
    metadata: &str,
    blocks: &[Value],
) -> Value {
    json!({
        "type": "modal",
        "callback_id": callback_id,
        "private_metadata": metadata,
        "title": plain(title),
        "submit": plain(submit),
        "close": plain("Cancel"),
        "blocks": blocks,
    })
}

/// What a sent form holds, by field: what was typed or picked, a list of what was picked where
/// several may be, a day as it is written, and a moment in seconds.
pub(super) fn fields_of(payload: &Value) -> Row {
    let blocks = payload
        .pointer("/view/state/values")
        .and_then(Value::as_object);
    blocks
        .into_iter()
        .flat_map(Map::values)
        .filter_map(Value::as_object)
        .flatten()
        .map(|(name, sent)| (name.clone(), value_of(sent)))
        .collect()
}

fn value_of(sent: &Value) -> Value {
    if let Some(picked) = sent.get("selected_options").and_then(Value::as_array) {
        let values = picked.iter().filter_map(|option| option.get("value"));
        return values.cloned().collect();
    }
    [
        "/selected_option/value",
        "/selected_date",
        "/selected_date_time",
        "/value",
    ]
    .into_iter()
    .find_map(|at| sent.pointer(at).cloned())
    .unwrap_or_default()
}

/// Closes a sent form, and whatever it was opened over.
pub(super) fn closes() -> Response {
    Json(json!({ "response_action": "clear" })).into_response()
}

/// Leaves a sent form open, with what is wrong under its fields.
pub(super) fn stays_open<F: Into<String>>(
    problems: impl IntoIterator<Item = (F, String)>,
) -> Response {
    let errors: Row = problems
        .into_iter()
        .map(|(field, problem)| (field.into(), json!(problem)))
        .collect();
    Json(json!({ "response_action": "errors", "errors": errors })).into_response()
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::chat_create::ListChoice;

    fn menu(takes_several: bool) -> Menu<'static> {
        Menu {
            name: "labels",
            label: "Labels",
            placeholder: "Select Labels",
            hint: None,
            takes_several,
            is_optional: true,
        }
    }

    fn list(length: u128) -> ChoiceList {
        let choices: Vec<ListChoice> = (1..=length)
            .map(|number| ListChoice {
                id: Uuid::from_u128(number),
                label: format!("label {number} {}", "x".repeat(80)),
            })
            .collect();
        ChoiceList {
            total: choices.len(),
            choices,
        }
    }

    #[test]
    fn a_menu_keeps_to_what_slack_takes() {
        assert_eq!(menu(true).of(&ChoiceList::default()), None);

        let field = menu(false).of(&list(2)).unwrap_or_default();
        assert_eq!(field["block_id"], "labels");
        assert_eq!(field["element"]["action_id"], "labels");
        assert_eq!(field["element"]["type"], "static_select");
        assert_eq!(field.get("hint"), None);
        let label = field["element"]["options"][1]["text"]["text"].as_str();
        let label = label.unwrap_or_default();
        assert!(label.starts_with("label 2 xx") && label.ends_with('…'));
        assert_eq!(label.chars().count(), 75);

        let field = menu(true).of(&list(201)).unwrap_or_default();
        assert_eq!(field["element"]["type"], "multi_static_select");
        assert_eq!(field["element"].get("options"), None);
        let groups = field["element"]["option_groups"].as_array();
        let groups: Vec<(&str, usize)> = groups
            .into_iter()
            .flatten()
            .map(|group| {
                let label = group["label"]["text"].as_str();
                let options = group["options"].as_array().map_or(0, Vec::len);
                (label.unwrap_or_default(), options)
            })
            .collect();
        assert_eq!(
            groups,
            [("1 to 100", 100), ("101 to 200", 100), ("201 to 201", 1)]
        );
    }

    #[test]
    fn a_sent_form_is_read_by_its_fields() {
        let payload = json!({ "view": { "state": { "values": {
            "title": { "title": { "type": "plain_text_input", "value": "Checkout is down" } },
            "text": { "text": { "type": "plain_text_input", "value": null } },
            "severity": { "severity": {
                "type": "static_select", "selected_option": { "value": "critical" },
            } },
            "status": { "status": { "type": "static_select", "selected_option": null } },
            "labels": { "labels": {
                "type": "multi_static_select",
                "selected_options": [{ "value": "a" }, { "value": "b" }],
            } },
            "box": { "box": { "type": "checkboxes", "selected_options": [] } },
            "start": { "start": { "type": "datetimepicker", "selected_date_time": 1_766_534_400 } },
            "day": { "day": { "type": "datepicker", "selected_date": "2025-12-24" } },
            "count": { "count": { "type": "number_input", "value": "4.5" } },
        } } } });
        assert_eq!(
            Value::Object(fields_of(&payload)),
            json!({
                "title": "Checkout is down",
                "text": null,
                "severity": "critical",
                "status": null,
                "labels": ["a", "b"],
                "box": [],
                "start": 1_766_534_400,
                "day": "2025-12-24",
                "count": "4.5",
            })
        );
        assert!(fields_of(&json!({})).is_empty());
    }
}
