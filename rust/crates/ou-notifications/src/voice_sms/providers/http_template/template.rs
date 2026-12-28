//! The placeholders of a template, and where an answer has what is looked for in it
//! (Node `HttpTemplateRenderer.ts`).

use ou_config::escape::escape_xml;
use ou_config::js::{number_to_string, value_to_string};
use ou_config::{TextRoom, TextTooLong, MAX_FILLED_MB};
use serde_json::Value;

use crate::email_providers::encode_uri_component;

/// How a value is written, so that it stays one where it is put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Escape {
    /// Inside a string of JSON.
    Json,
    /// As a value of a form or a query.
    Form,
    Xml,
    Raw,
}

impl Escape {
    /// How a body of `content_type` has its values written.
    pub(super) fn of_type(content_type: &str) -> Self {
        let kind = content_type.split(';').next().unwrap_or_default();
        match kind.trim().to_lowercase().as_str() {
            "application/json" => Self::Json,
            "application/x-www-form-urlencoded" => Self::Form,
            "application/xml" | "text/xml" => Self::Xml,
            kind if kind.ends_with("+json") => Self::Json,
            kind if kind.ends_with("+xml") => Self::Xml,
            _ => Self::Raw,
        }
    }

    fn named(filter: &str) -> Option<Self> {
        match filter {
            "json" => Some(Self::Json),
            "form" | "query" | "url" => Some(Self::Form),
            "xml" => Some(Self::Xml),
            "raw" => Some(Self::Raw),
            _ => None,
        }
    }

    fn written(self, value: &str) -> String {
        match self {
            Self::Json => {
                // The quotes are its first and its last byte.
                let quoted = Value::from(value).to_string();
                quoted[1..quoted.len() - 1].to_owned()
            }
            Self::Form => encode_uri_component(value),
            Self::Xml => escape_xml(value),
            Self::Raw => value.to_owned(),
        }
    }
}

/// `template` with every `{{name}}` and `{{ name | filter }}` filled in with one of the
/// `values`. A name or a filter there is none of stays as it is written.
///
/// # Errors
/// When the values add more to the text than [`MAX_FILLED_MB`].
pub(super) fn render(
    template: &str,
    values: &[(&str, impl AsRef<str>)],
    escape: Escape,
) -> Result<String, TextTooLong> {
    let room = TextRoom::of_megabytes(MAX_FILLED_MB);
    let mut rendered = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(at) = rest.find("{{") {
        rendered.push_str(&rest[..at]);
        let opened = &rest[at..];
        let filled = placeholder(&opened[2..]).and_then(|(name, filter, after)| {
            let (_, value) = values.iter().find(|(known, _)| *known == name)?;
            Some((filter.unwrap_or(escape).written(value.as_ref()), after))
        });
        match filled {
            Some((value, after)) => {
                room.take(value.len())?;
                rendered.push_str(&value);
                rest = after;
            }
            None => {
                rendered.push('{');
                rest = &opened[1..];
            }
        }
    }
    rendered.push_str(rest);
    Ok(rendered)
}

/// The name and the filter of the placeholder that `text` is the inside of, and what follows it.
fn placeholder(text: &str) -> Option<(&str, Option<Escape>, &str)> {
    let word = |text: &'_ str| {
        let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
        text.find(|c| !is_part(c)).filter(|end| *end > 0)
    };
    let text = text.trim_start();
    let (name, after) = text.split_at(word(text)?);
    let after = after.trim_start();
    let (filter, after) = match after.strip_prefix('|') {
        Some(filter) => {
            let filter = filter.trim_start();
            let (filter, after) = filter.split_at(word(filter)?);
            (Some(Escape::named(filter)?), after.trim_start())
        }
        None => (None, after),
    };
    Some((name, filter, after.strip_prefix("}}")?))
}

/// The text or the number in `answer` at `path`, such as `data.messages[0].id`.
pub(super) fn at_path(answer: &Value, path: &str) -> Option<String> {
    let path = path.replace('[', ".").replace(']', "");
    let steps = path
        .split('.')
        .map(str::trim)
        .filter(|step| !step.is_empty());
    let mut found = answer;
    for step in steps {
        found = match found {
            Value::Array(items) => items.get(step.parse::<usize>().ok()?)?,
            Value::Object(fields) => fields.get(step)?,
            _ => return None,
        };
    }
    match found {
        Value::String(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        }
        Value::Number(number) if number.is_f64() => number.as_f64().map(number_to_string),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Where gateways put the ID of a message.
const ID_PATHS: [&str; 11] = [
    "0.id",
    "0.message_id",
    "id",
    "message_id",
    "messageId",
    "sms_id",
    "data.id",
    "data.message_id",
    "data.sms_id",
    "data.0.id",
    "result.id",
];

/// The ID a gateway's `answer` gives a message: at `path` when the settings name it.
pub(super) fn message_id(answer: &str, path: Option<&str>) -> Option<String> {
    let answer: Value = serde_json::from_str(answer).ok()?;
    path.and_then(|path| at_path(&answer, path))
        .or_else(|| ID_PATHS.iter().find_map(|path| at_path(&answer, path)))
}

/// A saved header's value as text.
pub(super) fn text_of(value: &Value) -> String {
    value_to_string(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn placeholders_are_filled_in_and_anything_else_is_left() {
        let values = [
            ("to", "+1 & 2"),
            ("message", "He said \"no\"\n<b>it's</b>"),
            ("title", "\u{1b}[31mdown\u{1b}[0m & out"),
        ];
        for (template, expected) in [
            ("{{to}}", "+1 & 2"),
            (
                "{{ to }}|{{to|form}}|{{ to | url }}",
                "+1 & 2|%2B1%20%26%202|%2B1%20%26%202",
            ),
            ("{{message|json}}", "He said \\\"no\\\"\\n<b>it's</b>"),
            (
                "{{message | xml}}",
                "He said &quot;no&quot;\n&lt;b&gt;it&apos;s&lt;/b&gt;",
            ),
            // The colour of a log line, which XML cannot carry.
            ("{{title | xml}}", "[31mdown[0m &amp; out"),
            // No name or filter there is.
            (
                "{{from}} {{to|base64}} {{}} {{ to",
                "{{from}} {{to|base64}} {{}} {{ to",
            ),
            ("{{{to}}}", "{+1 & 2}"),
            ("{{{{to}}", "{{+1 & 2"),
        ] {
            assert_eq!(
                render(template, &values, Escape::Raw).as_deref(),
                Ok(expected),
                "{template}"
            );
        }
    }

    #[test]
    fn what_the_values_add_to_a_request_has_a_limit() {
        let long = "x".repeat(1024 * 1024);
        let values = [("message", long.as_str())];
        let of = |times: usize| {
            render(&"{{message}} ".repeat(times), &values, Escape::Raw)
                .map(|request| request.len())
                .map_err(|too_long| too_long.to_string())
        };
        assert_eq!(of(16), Ok(16 * (long.len() + 1)));
        assert_eq!(of(17), Err("more than 16 MB of text".to_owned()));
    }

    #[test]
    fn values_are_written_as_the_body_s_type_wants_them() {
        for (content_type, expected) in [
            ("application/json; charset=utf-8", Escape::Json),
            ("application/vnd.api+json", Escape::Json),
            ("Application/X-WWW-Form-Urlencoded", Escape::Form),
            ("text/xml", Escape::Xml),
            ("application/soap+xml", Escape::Xml),
            ("text/plain", Escape::Raw),
            ("", Escape::Raw),
        ] {
            assert_eq!(Escape::of_type(content_type), expected, "{content_type}");
        }
    }

    #[test]
    fn an_answer_s_id_is_found_where_the_settings_or_gateways_put_it() {
        let answer = json!({ "data": { "sent": [{ "id": " a-1 " }], "sms_id": 42 }, "ok": true });
        let answer = answer.to_string();
        for (path, expected) in [
            (Some("data.sent[0].id"), "a-1"),
            (Some("data.sent.0.id"), "a-1"),
            // Not there, or no text: what gateways use otherwise.
            (Some("data.sent[1].id"), "42"),
            (Some("ok"), "42"),
            (None, "42"),
        ] {
            assert_eq!(
                message_id(&answer, path).as_deref(),
                Some(expected),
                "{path:?}"
            );
        }
        assert_eq!(message_id("OK", Some("id")), None);
    }
}
