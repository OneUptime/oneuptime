//! What the API answered, as the agent prints it (`renderProxmoxData`). What an OpenStack cloud
//! answers is printed the same way.

use crate::resource_ai::MAX_RESOURCE_OUTPUT_BYTES;
use ou_command_redaction::REDACTED_MARKER;
use ou_config::js_json::{self, JsValue};
use ou_resource_policy::core::utf16_len;
use ou_resource_policy::proxmox::ProxmoxOutputFormat;
use std::collections::HashMap;

/// How much of an answer is printed before it is redacted and cut to what OneUptime keeps:
/// enough to fill that, without redacting megabytes nobody sees.
pub(crate) const RENDER_BUDGET_BYTES: usize = 4 * MAX_RESOURCE_OUTPUT_BYTES;

/// The columns of a table that come first, where it has them.
const LEADING_COLUMNS: [&str; 6] = ["id", "type", "node", "vmid", "name", "status"];

/// What is printed of an answer, and how many list entries, or fields, were left out of it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Rendered {
    pub(crate) text: String,
    pub(crate) omitted: usize,
}

/// Which names are a secret's: those behind which the redactor masks what stands. It is asked
/// once for each.
pub(crate) struct SecretNames {
    redact: fn(&str) -> String,
    known: HashMap<String, bool>,
}

impl SecretNames {
    pub(crate) fn new(redact: fn(&str) -> String) -> Self {
        Self {
            redact,
            known: HashMap::new(),
        }
    }

    pub(crate) fn has(&mut self, name: &str) -> bool {
        if let Some(is_secret) = self.known.get(name) {
            return *is_secret;
        }
        let line = format!("{name}: oneuptime-column-probe");
        let is_secret = (self.redact)(&line) != line;
        self.known.insert(name.to_string(), is_secret);
        is_secret
    }
}

/// `data` in the format a command asks for: JSON, indented or on one line, or text. As text a
/// list of objects is an aligned table, an object is its fields line by line, and a list of
/// values has one on each line.
///
/// Of a list or an object longer than `budget_bytes`, whole entries are printed until it is
/// used up: a secret is never cut in half, where the redactor would not know it. The redactor
/// does not see a name next to a value in a table, so what `is_secret_name` says is one has its
/// column masked here.
pub(crate) fn render(
    data: &JsValue,
    format: ProxmoxOutputFormat,
    budget_bytes: usize,
    is_secret_name: &mut dyn FnMut(&str) -> bool,
) -> Rendered {
    match format {
        ProxmoxOutputFormat::Text => render_text(data, budget_bytes, is_secret_name),
        ProxmoxOutputFormat::JsonPretty => render_json(data, true, budget_bytes),
        ProxmoxOutputFormat::Json => render_json(data, false, budget_bytes),
    }
}

/// One value as text: a word or a number as it is, anything nested as JSON on one line.
pub(crate) fn text_value(value: &JsValue) -> String {
    match value {
        JsValue::Null => String::new(),
        // A line break in it would break the lines the redactor reads.
        JsValue::String(text) if !text.contains(|c: char| c.is_ascii_control()) => text.clone(),
        other => js_json::stringify(other),
    }
}

/// A body that is not the API's JSON, cut at a line when it is long (`limitRawText`).
pub(crate) fn limited(body: &str) -> String {
    if body.len() <= RENDER_BUDGET_BYTES {
        return body.to_string();
    }
    let head = body.floor_char_boundary(RENDER_BUDGET_BYTES);
    let kept = body
        .get(..head)
        .and_then(|head| head.rsplit_once('\n'))
        .map_or("", |(lines, _)| lines);
    format!("{kept}\n... [the rest of the answer is not shown]")
}

/// How many of `sizes`, in their order, fit the budget: always the first, and never a part of
/// one.
fn within_budget(sizes: impl Iterator<Item = usize>, budget_bytes: usize) -> usize {
    let mut used = 0;
    let mut taken = 0;
    for size in sizes {
        if taken > 0 && used + size > budget_bytes {
            break;
        }
        taken += 1;
        used += size + 2;
    }
    taken
}

fn json_size(value: &JsValue) -> usize {
    js_json::stringify(value).len()
}

fn json_of(value: &JsValue, is_pretty: bool) -> String {
    if is_pretty {
        js_json::stringify_indented(value).replace('\n', "\n  ")
    } else {
        js_json::stringify(value)
    }
}

/// `entries` between `open` and `close`, each on a line of its own when it `is_pretty`.
fn enclosed(open: char, entries: &[String], close: char, is_pretty: bool) -> String {
    if entries.is_empty() {
        format!("{open}{close}")
    } else if is_pretty {
        format!("{open}\n  {}\n{close}", entries.join(",\n  "))
    } else {
        format!("{open}{}{close}", entries.join(","))
    }
}

fn render_json(data: &JsValue, is_pretty: bool, budget_bytes: usize) -> Rendered {
    match data {
        JsValue::Array(items) => {
            let taken = within_budget(items.iter().map(json_size), budget_bytes);
            let entries: Vec<String> = items
                .iter()
                .take(taken)
                .map(|item| json_of(item, is_pretty))
                .collect();
            Rendered {
                text: enclosed('[', &entries, ']', is_pretty),
                omitted: items.len() - taken,
            }
        }
        JsValue::Object(object) => {
            let sizes = object
                .iter()
                .map(|(key, value)| json_size(value) + key.len());
            let taken = within_budget(sizes, budget_bytes);
            let after_key = if is_pretty { ": " } else { ":" };
            let entries: Vec<String> = object
                .iter()
                .take(taken)
                .map(|(key, value)| {
                    let mut entry = String::new();
                    js_json::write_string(&mut entry, &key);
                    entry.push_str(after_key);
                    entry.push_str(&json_of(value, is_pretty));
                    entry
                })
                .collect();
            Rendered {
                text: enclosed('{', &entries, '}', is_pretty),
                omitted: object.len() - taken,
            }
        }
        value => Rendered {
            text: js_json::stringify(value),
            omitted: 0,
        },
    }
}

/// `names` in the order `Array.sort` puts them.
fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort_by(|one, other| one.encode_utf16().cmp(other.encode_utf16()));
    names
}

fn render_text(
    data: &JsValue,
    budget_bytes: usize,
    is_secret_name: &mut dyn FnMut(&str) -> bool,
) -> Rendered {
    match data {
        JsValue::Array(items) => {
            let taken = within_budget(items.iter().map(json_size), budget_bytes);
            let shown = items.get(..taken).unwrap_or_default();
            let is_table = !shown.is_empty() && shown.iter().all(|row| row.as_object().is_some());
            let text = if is_table {
                render_table(shown, is_secret_name)
            } else {
                let lines: Vec<String> = shown.iter().map(text_value).collect();
                lines.join("\n")
            };
            Rendered {
                text,
                omitted: items.len() - taken,
            }
        }
        JsValue::Object(object) => {
            let keys = sorted(object.keys());
            let value_of = |key: &String| object.get(key).unwrap_or(&JsValue::Null);
            let sizes = keys.iter().map(|key| key.len() + json_size(value_of(key)));
            let taken = within_budget(sizes, budget_bytes);
            let lines: Vec<String> = keys
                .iter()
                .take(taken)
                .map(|key| format!("{key}: {}", text_value(value_of(key))))
                .collect();
            Rendered {
                text: lines.join("\n"),
                omitted: keys.len() - taken,
            }
        }
        value => Rendered {
            text: text_value(value),
            omitted: 0,
        },
    }
}

/// The columns of a table of these rows: those people look for first, then the others by name.
fn columns_of(rows: &[JsValue]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for row in rows.iter().filter_map(JsValue::as_object) {
        for name in row.keys() {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    let (mut columns, others): (Vec<String>, Vec<String>) = names
        .into_iter()
        .partition(|name| LEADING_COLUMNS.contains(&name.as_str()));
    columns.sort_by_key(|name| LEADING_COLUMNS.iter().position(|leading| leading == name));
    columns.extend(sorted(others));
    columns
}

fn render_table(rows: &[JsValue], is_secret_name: &mut dyn FnMut(&str) -> bool) -> String {
    let columns = columns_of(rows);
    let are_secret: Vec<bool> = columns.iter().map(|name| is_secret_name(name)).collect();
    let mut lines: Vec<Vec<String>> = vec![columns.clone()];
    for row in rows {
        // An entry of a guest's pending changes names its secret in "key".
        let names_a_secret = row
            .get("key")
            .and_then(JsValue::as_str)
            .is_some_and(&mut *is_secret_name);
        let cells = columns.iter().zip(&are_secret).map(|(name, is_secret)| {
            let text = row.get(name).map(text_value).unwrap_or_default();
            let is_masked = *is_secret || (names_a_secret && name != "key");
            if is_masked && !text.is_empty() {
                REDACTED_MARKER.to_string()
            } else {
                text
            }
        });
        lines.push(cells.collect());
    }
    let widths: Vec<usize> = (0..columns.len())
        .map(|column| {
            let cells = lines.iter().filter_map(|cells| cells.get(column));
            cells.map(|cell| utf16_len(cell)).max().unwrap_or_default()
        })
        .collect();
    let aligned: Vec<String> = lines
        .iter()
        .map(|cells| {
            let mut line = String::new();
            for (cell, width) in cells.iter().zip(&widths) {
                line.push_str(cell);
                let gap = width.saturating_sub(utf16_len(cell)) + 2;
                line.push_str(&" ".repeat(gap));
            }
            line.trim_end().to_string()
        })
        .collect();
    aligned.join("\n")
}

#[cfg(test)]
mod tests;
