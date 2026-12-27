//! Xen Orchestra's JSON as JavaScript reads and prints it: `JSON.parse` keeps an object's keys
//! in their order (array indices first, ascending), every number is a double, and
//! `JSON.stringify` prints them back so. What the agent prints of an answer is what Node's agent
//! printed of it, key for key.

use ou_resource_policy::core::{js_trim, utf16_len};
use ou_resource_policy::xcp_ng_filter::js_number_to_string;
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use std::fmt;

/// A JSON value with its object keys in JavaScript's order.
#[derive(Debug, Clone, PartialEq)]
pub enum XoJson {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<XoJson>),
    Object(Vec<(String, XoJson)>),
}

impl XoJson {
    /// A property of an object (`object[key]`), `None` for anything else.
    pub fn get(&self, key: &str) -> Option<&XoJson> {
        match self {
            XoJson::Object(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// A property that is a string.
    pub fn str_of(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(XoJson::String(text)) => Some(text.as_str()),
            _ => None,
        }
    }

    pub fn is_object(&self) -> bool {
        matches!(self, XoJson::Object(_))
    }

    /// JavaScript's truthiness, for `a || b`.
    pub fn is_truthy(&self) -> bool {
        match self {
            XoJson::Null => false,
            XoJson::Bool(flag) => *flag,
            XoJson::Number(number) => *number != 0.0 && !number.is_nan(),
            XoJson::String(text) => !text.is_empty(),
            XoJson::Array(_) | XoJson::Object(_) => true,
        }
    }
}

/// Whether a key is an array index, which JavaScript enumerates first, in ascending order.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    key.parse::<u64>()
        .ok()
        .filter(|index| *index < 4_294_967_295)
        .and_then(|index| u32::try_from(index).ok())
}

/// An object's entries in the order JavaScript enumerates them.
fn in_javascript_order(entries: Vec<(String, XoJson)>) -> Vec<(String, XoJson)> {
    let (mut indices, named): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|(key, _)| array_index(key).is_some());
    indices.sort_by_key(|(key, _)| array_index(key));
    indices.extend(named);
    indices
}

struct XoJsonVisitor;

impl<'de> Visitor<'de> for XoJsonVisitor {
    type Value = XoJson;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<XoJson, E> {
        Ok(XoJson::Bool(value))
    }

    #[allow(clippy::cast_precision_loss)]
    fn visit_i64<E>(self, value: i64) -> Result<XoJson, E> {
        Ok(XoJson::Number(value as f64))
    }

    #[allow(clippy::cast_precision_loss)]
    fn visit_u64<E>(self, value: u64) -> Result<XoJson, E> {
        Ok(XoJson::Number(value as f64))
    }

    fn visit_f64<E>(self, value: f64) -> Result<XoJson, E> {
        Ok(XoJson::Number(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<XoJson, E> {
        Ok(XoJson::String(value.to_string()))
    }

    fn visit_string<E>(self, value: String) -> Result<XoJson, E> {
        Ok(XoJson::String(value))
    }

    fn visit_unit<E>(self) -> Result<XoJson, E> {
        Ok(XoJson::Null)
    }

    fn visit_none<E>(self) -> Result<XoJson, E> {
        Ok(XoJson::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<XoJson, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<XoJson>()? {
            items.push(item);
        }
        Ok(XoJson::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<XoJson, A::Error> {
        let mut entries: Vec<(String, XoJson)> = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, XoJson>()? {
            // A key given twice keeps its first place and its last value, as JSON.parse does.
            match entries.iter_mut().find(|(known, _)| *known == key) {
                Some(entry) => entry.1 = value,
                None => entries.push((key, value)),
            }
        }
        Ok(XoJson::Object(in_javascript_order(entries)))
    }
}

impl<'de> Deserialize<'de> for XoJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(XoJsonVisitor)
    }
}

/// The body as JSON, or `None` when it is not (`parseXoJson`).
pub fn parse_xo_json(body: &str) -> Option<XoJson> {
    if body.is_empty() {
        return None;
    }
    serde_json::from_str::<XoJson>(body).ok()
}

/// A string as `JSON.stringify` quotes it.
pub fn quote_json(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

fn write_json(value: &XoJson, indent: Option<&str>, current: &str, out: &mut String) {
    match value {
        XoJson::Null => out.push_str("null"),
        XoJson::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        XoJson::Number(number) => {
            if number.is_finite() {
                out.push_str(&js_number_to_string(*number));
            } else {
                out.push_str("null");
            }
        }
        XoJson::String(text) => quote_json(text, out),
        XoJson::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            let inner = indent.map(|step| format!("{current}{step}"));
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if let Some(inner) = &inner {
                    out.push('\n');
                    out.push_str(inner);
                }
                write_json(item, indent, inner.as_deref().unwrap_or(""), out);
            }
            if indent.is_some() {
                out.push('\n');
                out.push_str(current);
            }
            out.push(']');
        }
        XoJson::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            let inner = indent.map(|step| format!("{current}{step}"));
            for (index, (key, item)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if let Some(inner) = &inner {
                    out.push('\n');
                    out.push_str(inner);
                }
                quote_json(key, out);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                write_json(item, indent, inner.as_deref().unwrap_or(""), out);
            }
            if indent.is_some() {
                out.push('\n');
                out.push_str(current);
            }
            out.push('}');
        }
    }
}

/// `JSON.stringify(value)`.
pub fn stringify(value: &XoJson) -> String {
    let mut out = String::new();
    write_json(value, None, "", &mut out);
    out
}

/// `JSON.stringify(value, null, 2)`.
pub fn stringify_pretty(value: &XoJson) -> String {
    let mut out = String::new();
    write_json(value, Some("  "), "", &mut out);
    out
}

/// How many bytes a value takes as compact JSON (`jsonSize`).
fn json_size(value: &XoJson) -> usize {
    stringify(value).len()
}

fn indent_lines(text: &str, indent: &str) -> String {
    text.replace('\n', &format!("\n{indent}"))
}

/// The entries (or fields) to print: as many as fit the budget, always at least the first, never
/// part of one, so a secret is never split where the redactor cannot recognise it
/// (`takeWithinBudget`).
fn take_within_budget<T>(items: &[T], measure: impl Fn(&T) -> usize, budget_bytes: usize) -> usize {
    let mut taken = 0usize;
    let mut used = 0usize;
    for item in items {
        let size = measure(item);
        if taken > 0 && used + size > budget_bytes {
            break;
        }
        taken += 1;
        used += size + 2;
    }
    taken
}

/// Xen Orchestra's answer as indented JSON, and how many list entries (or fields) were left
/// out to stay within the budget (`renderXoData`).
pub fn render_xo_data(data: &XoJson, budget_bytes: usize) -> (String, usize) {
    match data {
        XoJson::Array(items) => {
            let taken = take_within_budget(items, json_size, budget_bytes);
            let rendered: Vec<String> = items
                .iter()
                .take(taken)
                .map(|item| format!("  {}", indent_lines(&stringify_pretty(item), "  ")))
                .collect();
            let text = if rendered.is_empty() {
                "[]".to_string()
            } else {
                format!("[\n{}\n]", rendered.join(",\n"))
            };
            (text, items.len() - taken)
        }
        XoJson::Object(entries) => {
            let taken = take_within_budget(
                entries,
                |(key, value)| json_size(value) + utf16_len(key),
                budget_bytes,
            );
            let rendered: Vec<String> = entries
                .iter()
                .take(taken)
                .map(|(key, value)| {
                    let mut quoted = String::new();
                    quote_json(key, &mut quoted);
                    format!(
                        "  {quoted}: {}",
                        indent_lines(&stringify_pretty(value), "  ")
                    )
                })
                .collect();
            let text = if rendered.is_empty() {
                "{}".to_string()
            } else {
                format!("{{\n{}\n}}", rendered.join(",\n"))
            };
            (text, entries.len() - taken)
        }
        other => (stringify_pretty(other), 0),
    }
}

/// The longest text from Xen Orchestra (an error, a status line) quoted.
const MAX_XO_MESSAGE_CHARS: usize = 500;

/// Text from Xen Orchestra on one line, cut at 500 characters (`shorten`).
pub fn shorten(text: &str) -> String {
    let mut flat = String::new();
    let mut in_space = false;
    for character in text.chars() {
        if ou_resource_policy::core::is_js_whitespace(character) {
            if !in_space {
                flat.push(' ');
            }
            in_space = true;
        } else {
            flat.push(character);
            in_space = false;
        }
    }
    let flat = js_trim(&flat);
    if utf16_len(flat) > MAX_XO_MESSAGE_CHARS {
        let units: Vec<u16> = flat.encode_utf16().take(MAX_XO_MESSAGE_CHARS).collect();
        format!("{}...", String::from_utf16_lossy(&units))
    } else {
        flat.to_string()
    }
}

/// What Xen Orchestra's error answer says (`{"error": "...", "data": ..., "info": "..."}`), as
/// one line; "" when the body is not one (`describeXoError`).
pub fn describe_xo_error(body: Option<&XoJson>) -> String {
    let Some(body) = body.filter(|body| body.is_object()) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(error) = body.str_of("error").filter(|error| !error.is_empty()) {
        parts.push(shorten(error));
    }
    if let Some(code) = body
        .get("data")
        .filter(|data| data.is_object())
        .and_then(|data| data.str_of("code"))
        .filter(|code| !code.is_empty())
    {
        parts.push(code.to_string());
    }
    if let Some(info) = body.str_of("info").filter(|info| !info.is_empty()) {
        parts.push(shorten(info));
    }
    parts.join(" - ")
}

/// The privileges Xen Orchestra says the token's user lacks (a 403's
/// `data.missingPrivileges`), as "resource:action" words (`readMissingPrivileges`).
pub fn read_missing_privileges(body: Option<&XoJson>) -> Vec<String> {
    let Some(XoJson::Array(missing)) = body
        .and_then(|body| body.get("data"))
        .filter(|data| data.is_object())
        .and_then(|data| data.get("missingPrivileges"))
    else {
        return Vec::new();
    };
    missing
        .iter()
        .filter(|entry| entry.is_object())
        .map(|entry| {
            format!(
                "{}:{}",
                entry.str_of("resource").unwrap_or("?"),
                entry.str_of("action").unwrap_or("?")
            )
        })
        .take(10)
        .collect()
}

/// A user's effective privileges (`GET /users/<id>/acl-privileges`) as the changes they allow:
/// every privilege whose effect is not deny and whose action is not read, each once, at most 64
/// (`readAllowedChanges`).
pub fn read_allowed_changes(privileges: Option<&XoJson>) -> Vec<String> {
    let Some(XoJson::Array(privileges)) = privileges else {
        return Vec::new();
    };
    let mut changes: Vec<String> = Vec::new();
    for privilege in privileges {
        if !privilege.is_object()
            || privilege.get("effect") == Some(&XoJson::String("deny".to_string()))
        {
            continue;
        }
        let action = privilege.str_of("action").unwrap_or("");
        let resource = privilege.str_of("resource").unwrap_or("");
        if action == "read" {
            continue;
        }
        let change = format!(
            "{}:{}",
            if resource.is_empty() { "?" } else { resource },
            if action.is_empty() { "?" } else { action }
        );
        if !changes.contains(&change) {
            changes.push(change);
        }
    }
    changes.truncate(64);
    changes
}

/// The first few changes, and how many more: "vm:start, vm:shutdown and 4 more"
/// (`describeChanges`).
pub fn describe_changes(changes: &[String]) -> String {
    let shown: Vec<&str> = changes.iter().take(6).map(String::as_str).collect();
    let more = changes.len().saturating_sub(shown.len());
    format!(
        "{}{}",
        shown.join(", "),
        if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_prints_as_javascript_printed_it() {
        let parsed = parse_xo_json(r#"{"b":1,"a":[true,null,"x\n"],"2":2.50,"10":1e21,"1":-0}"#);
        let Some(parsed) = parsed else {
            unreachable!("valid JSON");
        };
        assert_eq!(
            stringify(&parsed),
            r#"{"1":0,"2":2.5,"10":1e+21,"b":1,"a":[true,null,"x\n"]}"#
        );
        assert_eq!(
            stringify_pretty(&parsed),
            "{\n  \"1\": 0,\n  \"2\": 2.5,\n  \"10\": 1e+21,\n  \"b\": 1,\n  \"a\": [\n    true,\n    null,\n    \"x\\n\"\n  ]\n}"
        );
        assert_eq!(
            parse_xo_json(r#"{"a":1,"a":2,"b":3}"#),
            Some(XoJson::Object(vec![
                ("a".to_string(), XoJson::Number(2.0)),
                ("b".to_string(), XoJson::Number(3.0))
            ]))
        );
        assert_eq!(parse_xo_json("nope"), None);
        assert_eq!(parse_xo_json(""), None);
    }

    #[test]
    fn a_long_answer_prints_whole_entries_until_the_budget() {
        let list = XoJson::Array(vec![
            XoJson::String("a".repeat(10)),
            XoJson::String("b".repeat(10)),
            XoJson::String("c".repeat(10)),
        ]);
        assert_eq!(
            render_xo_data(&list, 30),
            ("[\n  \"aaaaaaaaaa\",\n  \"bbbbbbbbbb\"\n]".to_string(), 1)
        );
        assert_eq!(render_xo_data(&list, 1).1, 2);
        assert_eq!(
            render_xo_data(&XoJson::Array(Vec::new()), 10),
            ("[]".to_string(), 0)
        );
        assert_eq!(
            render_xo_data(&XoJson::Number(3.0), 10),
            ("3".to_string(), 0)
        );
    }

    #[test]
    fn xen_orchestras_errors_and_privileges_read_as_node_read_them() {
        let error = parse_xo_json(
            r#"{"error":"no such object  \n x","data":{"code":"NOT_FOUND","missingPrivileges":[{"resource":"vm","action":"start"},{"action":"x"},3]},"info":"i"}"#,
        );
        assert_eq!(
            describe_xo_error(error.as_ref()),
            "no such object x - NOT_FOUND - i"
        );
        assert_eq!(
            read_missing_privileges(error.as_ref()),
            vec!["vm:start".to_string(), "?:x".to_string()]
        );
        let privileges = parse_xo_json(
            r#"[{"action":"read","resource":"vm"},{"action":"start","resource":"vm"},{"action":"start","resource":"vm"},{"action":"shutdown","resource":"vm","effect":"deny"},{"resource":"*","action":"*"}]"#,
        );
        assert_eq!(
            read_allowed_changes(privileges.as_ref()),
            vec!["vm:start".to_string(), "*:*".to_string()]
        );
        let many: Vec<String> = (0..8).map(|n| format!("vm:{n}")).collect();
        assert_eq!(
            describe_changes(&many),
            "vm:0, vm:1, vm:2, vm:3, vm:4, vm:5 and 2 more"
        );
        assert_eq!(shorten(&"x".repeat(501)), format!("{}...", "x".repeat(500)));
    }

    #[test]
    fn xo_json_visitor_handles_signed_owned_none_and_expecting() {
        assert_eq!(parse_xo_json("-42"), Some(XoJson::Number(-42.0)));
        assert_eq!(
            parse_xo_json(r#""a\"b""#),
            Some(XoJson::String("a\"b".to_string()))
        );
        let none_val: Result<XoJson, serde::de::value::Error> = XoJsonVisitor.visit_none();
        assert_eq!(none_val, Ok(XoJson::Null));
        let bad: Result<XoJson, serde::de::value::Error> = XoJsonVisitor.visit_bytes(b"raw");
        assert!(bad
            .err()
            .is_some_and(|e| e.to_string().contains("a JSON value")));
    }
}
