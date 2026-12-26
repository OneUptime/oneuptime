//! The raw copies of a syslog line hold what the scrub rules left of its parts (Node's
//! `SyslogRawCopies`, #9039).
//!
//! A syslog log keeps each part of its line on its own: the header's host, app, process id and
//! message id as attributes, each RFC 5424 structured-data parameter as
//! `syslog.structured.<SD-ID>.<name>`, and the message as the body. Beside them it keeps copies
//! of the text they were read from: the whole line as `syslog.raw`, and the structured data as
//! `syslog.structured.raw`.
//!
//! A scrub rule reads each part as what it is: a Sensitive Attribute Keys rule hides
//! `syslog.structured.auth_1.password`, whose key names a secret. The rules read the raw copies
//! only as the text they are, and would keep every such secret in them. So, after the rules have
//! run, each raw copy is put together again from the text it arrived as, each part replaced by
//! what the rules left of it - a parameter's value written with RFC 5424's escapes - and the copy
//! is then read by the rules as any attribute is. A part's value the record does not keep (a
//! parameter written twice keeps only one of its values) is what the rules leave of it read where
//! it would be kept.
//!
//! A copy none of whose parts the rules changed is left as the rules left it. A copy that cannot
//! be read into its parts keeps nothing once the rules changed any part of the log, rather than a
//! text that may keep what they hid: this server does not read where the header's fields sit in
//! a whole line, so a `syslog.raw` copy is that.

use crate::otlp_codec::{LogItemV3, ScalarEntityKeys};
use ou_network_events::syslog::message::syslog_structured_data_attribute_key;
use ou_network_events::syslog::structured_data::{
    escape_structured_data_value, read_structured_data,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

/// The copy of the line's structured data (`SyslogAttribute.StructuredRaw`).
pub const STRUCTURED_RAW_ATTRIBUTE: &str = "syslog.structured.raw";
/// The copy of the whole line (`SyslogAttribute.Raw`).
pub const RAW_ATTRIBUTE: &str = "syslog.raw";
/// What every structured-data parameter's attribute starts with.
const STRUCTURED_ATTRIBUTE_PREFIX: &str = "syslog.structured.";
/// The attributes that keep the header's fields.
const HEADER_ATTRIBUTES: [&str; 4] = [
    "syslog.hostname",
    "syslog.appName",
    "syslog.processId",
    "syslog.messageId",
];

/// A part of a raw copy that the record also keeps on its own.
#[derive(Debug)]
struct Part {
    /// Where it sits in the copy, as written.
    span: Range<usize>,
    /// What it holds: a parameter's value with its escapes read.
    value: String,
    /// The attribute that keeps it, or `None` for the message, which the body keeps.
    attribute: Option<String>,
    /// A parameter's value, written back with RFC 5424's escapes.
    is_structured_data_value: bool,
    /// Written without quotes (#9076): what takes its place is quoted, so that a replacement
    /// holding `]` or white space (`[REDACTED]`) is still well-formed.
    is_unquoted: bool,
}

/// A raw copy, and its parts when it can be read into them.
#[derive(Debug)]
struct RawCopy {
    attribute: &'static str,
    text: String,
    parts: Option<Vec<Part>>,
}

/// What each part's keeper held before the rules ran.
#[derive(Debug)]
struct KeptValues {
    body: Option<String>,
    attributes: BTreeMap<String, Option<String>>,
}

/// Runs `scrub` - a project's log scrub rules - over a syslog log, and puts its raw copies
/// together again from what the rules left of their parts (`SyslogRawCopies.scrubLog`). A log
/// with no raw copy is only scrubbed.
pub fn scrub_log(log: &mut LogItemV3, scrub: &mut dyn FnMut(&mut LogItemV3)) {
    let copies = read_copies(log);
    if copies.is_empty() {
        scrub(log);
        return;
    }
    // Read before the rules run: they change the log where it is.
    let before = kept_values(log, &copies);
    scrub(log);
    rebuild(log, &copies, &before, scrub);
}

/// The raw copies a log holds, each read into its parts.
fn read_copies(log: &LogItemV3) -> Vec<RawCopy> {
    let mut copies = Vec::new();
    if let Some(structured) = log
        .attributes
        .get(STRUCTURED_RAW_ATTRIBUTE)
        .filter(|text| !text.is_empty())
    {
        copies.push(RawCopy {
            attribute: STRUCTURED_RAW_ATTRIBUTE,
            text: structured.clone(),
            parts: Some(structured_data_parts(structured)),
        });
    }
    if let Some(line) = log
        .attributes
        .get(RAW_ATTRIBUTE)
        .filter(|text| !text.is_empty())
    {
        copies.push(RawCopy {
            attribute: RAW_ATTRIBUTE,
            text: line.clone(),
            parts: None,
        });
    }
    copies
}

/// Each parameter's value in structured data.
fn structured_data_parts(structured_data: &str) -> Vec<Part> {
    read_structured_data(structured_data)
        .params
        .into_iter()
        .map(|param| Part {
            span: param.value_span,
            attribute: Some(syslog_structured_data_attribute_key(
                &param.sd_id,
                &param.name,
            )),
            value: param.value,
            is_structured_data_value: true,
            is_unquoted: param.is_unquoted,
        })
        .collect()
}

fn kept_values(log: &LogItemV3, copies: &[RawCopy]) -> KeptValues {
    let attributes = keepers(log, copies)
        .into_iter()
        .map(|key| {
            let value = log.attributes.get(&key).cloned();
            (key, value)
        })
        .collect();
    KeptValues {
        body: log.body.clone(),
        attributes,
    }
}

/// The attributes whose values the rules may change in a copy's parts: the parts' own, and -
/// for a copy that could not be read into its parts - every part a syslog line can have.
fn keepers(log: &LogItemV3, copies: &[RawCopy]) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for copy in copies {
        match &copy.parts {
            Some(parts) => keys.extend(parts.iter().filter_map(|part| part.attribute.clone())),
            None => {
                keys.extend(HEADER_ATTRIBUTES.iter().map(|key| (*key).to_string()));
                keys.extend(
                    log.attributes
                        .keys()
                        .filter(|key| {
                            key.starts_with(STRUCTURED_ATTRIBUTE_PREFIX)
                                && key.as_str() != STRUCTURED_RAW_ATTRIBUTE
                        })
                        .cloned(),
                );
            }
        }
    }
    keys
}

fn rebuild(
    scrubbed: &mut LogItemV3,
    copies: &[RawCopy],
    before: &KeptValues,
    scrub: &mut dyn FnMut(&mut LogItemV3),
) {
    // What the rules leave of a value the record does not keep, read once each.
    let mut unkept: HashMap<String, String> = HashMap::new();
    let mut rebuilt: BTreeMap<String, String> = BTreeMap::new();
    for copy in copies {
        let Some(parts) = &copy.parts else {
            if any_kept_value_changed(scrubbed, before) {
                scrubbed.attributes.remove(copy.attribute);
            }
            continue;
        };
        let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
        for part in parts {
            let after = scrubbed_value_of(part, scrubbed, before, &mut unkept, scrub);
            if after != part.value {
                let escaped = if part.is_structured_data_value {
                    escape_structured_data_value(&after)
                } else {
                    after
                };
                let text = if part.is_structured_data_value && part.is_unquoted {
                    format!("\"{escaped}\"")
                } else {
                    escaped
                };
                replacements.push((part.span.clone(), text));
            }
        }
        // The rules read it as the attribute it is, and changed none of its parts.
        if replacements.is_empty() {
            continue;
        }
        rebuilt.insert(
            copy.attribute.to_string(),
            replace_spans(&copy.text, replacements),
        );
    }
    if rebuilt.is_empty() {
        return;
    }
    // Read by the rules as any attribute is.
    let mut read = alone(scrubbed, rebuilt.clone(), None);
    scrub(&mut read);
    for (key, text) in rebuilt {
        let value = read.attributes.get(&key).cloned().unwrap_or(text);
        scrubbed.attributes.insert(key, value);
    }
}

/// What the rules left of a part: its keeper's value after them, when the keeper held this very
/// value. A value the record does not keep is read by the rules on its own, where it would be
/// kept.
fn scrubbed_value_of(
    part: &Part,
    scrubbed: &LogItemV3,
    before: &KeptValues,
    unkept: &mut HashMap<String, String>,
    scrub: &mut dyn FnMut(&mut LogItemV3),
) -> String {
    let kept_before = match &part.attribute {
        None => before.body.as_ref(),
        Some(attribute) => before.attributes.get(attribute).and_then(Option::as_ref),
    };
    if kept_before == Some(&part.value) {
        let kept_after = match &part.attribute {
            None => scrubbed.body.as_ref(),
            Some(attribute) => scrubbed.attributes.get(attribute),
        };
        return kept_after.cloned().unwrap_or_else(|| part.value.clone());
    }
    let key = format!(
        "{}\u{0}{}",
        part.attribute.as_deref().unwrap_or_default(),
        part.value
    );
    if let Some(known) = unkept.get(&key) {
        return known.clone();
    }
    let value = match &part.attribute {
        None => {
            let mut read = alone(scrubbed, BTreeMap::new(), Some(part.value.clone()));
            scrub(&mut read);
            read.body
        }
        Some(attribute) => scrub_value(scrubbed, attribute, &part.value, scrub),
    }
    .unwrap_or_else(|| part.value.clone());
    unkept.insert(key, value.clone());
    value
}

/// What the rules leave of `value`, read on its own as the attribute `key` of a log like `of`.
pub(crate) fn scrub_value(
    of: &LogItemV3,
    key: &str,
    value: &str,
    scrub: &mut dyn FnMut(&mut LogItemV3),
) -> Option<String> {
    let only = BTreeMap::from([(key.to_string(), value.to_string())]);
    let mut read = alone(of, only, None);
    scrub(&mut read);
    read.attributes.remove(key)
}

fn any_kept_value_changed(scrubbed: &LogItemV3, before: &KeptValues) -> bool {
    scrubbed.body != before.body
        || before
            .attributes
            .iter()
            .any(|(key, value)| scrubbed.attributes.get(key) != value.as_ref())
}

/// `text` with each span replaced; the spans never overlap.
fn replace_spans(text: &str, mut replacements: Vec<(Range<usize>, String)>) -> String {
    replacements.sort_by_key(|(span, _)| span.start);
    let mut result = String::with_capacity(text.len());
    let mut written = 0usize;
    for (span, replacement) in replacements {
        result.push_str(text.get(written..span.start).unwrap_or_default());
        result.push_str(&replacement);
        written = span.end;
    }
    result.push_str(text.get(written..).unwrap_or_default());
    result
}

/// A log of `attributes` and `body` alone, for the rules to read them on their own: in the
/// project and of the entity of `of`, so the rules of that project and that service read it.
fn alone(of: &LogItemV3, attributes: BTreeMap<String, String>, body: Option<String>) -> LogItemV3 {
    LogItemV3 {
        id: String::new(),
        created_at: String::new(),
        project_id: of.project_id.clone(),
        primary_entity_id: of.primary_entity_id.clone(),
        primary_entity_type: of.primary_entity_type.clone(),
        time: String::new(),
        time_unix_nano: 0,
        severity_text: String::new(),
        severity_number: 0,
        attribute_keys: attributes.keys().cloned().collect(),
        attributes,
        sent: of.sent.clone(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        trace_id: None,
        span_id: None,
        session_id: String::new(),
        body,
        observed_time_unix_nano: None,
        dropped_attributes_count: None,
        flags: None,
        retention_date: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::SentAttributes;

    fn blank() -> LogItemV3 {
        LogItemV3 {
            id: String::new(),
            created_at: String::new(),
            project_id: String::new(),
            primary_entity_id: String::new(),
            primary_entity_type: None,
            time: String::new(),
            time_unix_nano: 0,
            severity_text: String::new(),
            severity_number: 0,
            attributes: BTreeMap::new(),
            sent: SentAttributes::default(),
            attribute_keys: Vec::new(),
            entity_keys: Vec::new(),
            scalar_entity_keys: ScalarEntityKeys::default(),
            trace_id: None,
            span_id: None,
            session_id: String::new(),
            body: None,
            observed_time_unix_nano: None,
            dropped_attributes_count: None,
            flags: None,
            retention_date: String::new(),
        }
    }

    /// A log of a project's service, with `attributes` and `body`.
    fn log(attributes: &[(&str, &str)], body: &str) -> LogItemV3 {
        let of = LogItemV3 {
            project_id: "p-1".to_string(),
            primary_entity_id: "service-1".to_string(),
            ..blank()
        };
        let attributes = attributes
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        alone(&of, attributes, Some(body.to_string()))
    }

    /// A rule that hides every attribute whose key names a password, and every `4111...` card
    /// number anywhere.
    fn hide_passwords_and_cards(log: &mut LogItemV3) {
        for (key, value) in log.attributes.iter_mut() {
            if key.ends_with(".password") {
                *value = "[REDACTED]".to_string();
            }
            *value = value.replace("4111111111111111", "[CARD]");
        }
        if let Some(body) = log.body.as_mut() {
            *body = body.replace("4111111111111111", "[CARD]");
        }
    }

    #[test]
    fn a_hidden_parameter_is_hidden_in_the_structured_data_copy_too() {
        let structured = r#"[auth@1 user="ada" password="s3cret"][req@1 id="7"]"#;
        let mut row = log(
            &[
                (STRUCTURED_RAW_ATTRIBUTE, structured),
                ("syslog.structured.auth_1.user", "ada"),
                ("syslog.structured.auth_1.password", "s3cret"),
                ("syslog.structured.req_1.id", "7"),
            ],
            "login",
        );
        scrub_log(&mut row, &mut hide_passwords_and_cards);
        assert_eq!(
            row.attributes["syslog.structured.auth_1.password"],
            "[REDACTED]"
        );
        // Written back with RFC 5424's escapes: still structured data a reader can read.
        assert_eq!(
            row.attributes[STRUCTURED_RAW_ATTRIBUTE],
            r#"[auth@1 user="ada" password="[REDACTED\]"][req@1 id="7"]"#
        );
    }

    #[test]
    fn an_unquoted_value_is_quoted_when_something_takes_its_place() {
        let mut row = log(
            &[
                (STRUCTURED_RAW_ATTRIBUTE, "[auth@1 password=s3cret]"),
                ("syslog.structured.auth_1.password", "s3cret"),
            ],
            "login",
        );
        scrub_log(&mut row, &mut hide_passwords_and_cards);
        assert_eq!(
            row.attributes[STRUCTURED_RAW_ATTRIBUTE],
            r#"[auth@1 password="[REDACTED\]"]"#
        );
    }

    #[test]
    fn a_value_the_record_does_not_keep_is_read_on_its_own() {
        // A parameter written twice keeps one value: the other is hidden where it would be kept.
        let structured = r#"[auth@1 password="first"][auth@1 password="second"]"#;
        let mut row = log(
            &[
                (STRUCTURED_RAW_ATTRIBUTE, structured),
                ("syslog.structured.auth_1.password", "second"),
            ],
            "login",
        );
        scrub_log(&mut row, &mut hide_passwords_and_cards);
        assert_eq!(
            row.attributes[STRUCTURED_RAW_ATTRIBUTE],
            r#"[auth@1 password="[REDACTED\]"][auth@1 password="[REDACTED\]"]"#
        );
    }

    #[test]
    fn a_copy_nothing_was_hidden_in_is_left_as_the_rules_left_it() {
        let structured = r#"[req@1 id="7" card="4111111111111111"]"#;
        let mut row = log(
            &[
                (STRUCTURED_RAW_ATTRIBUTE, structured),
                ("syslog.structured.req_1.id", "7"),
                ("syslog.structured.req_1.card", "4111111111111111"),
            ],
            "paid",
        );
        let mut untouched = row.clone();
        // Rules that change nothing change no copy.
        scrub_log(&mut untouched, &mut |_| {});
        assert_eq!(untouched.attributes[STRUCTURED_RAW_ATTRIBUTE], structured);
        // A pattern rule hides the card in the parameter and in the copy alike.
        scrub_log(&mut row, &mut hide_passwords_and_cards);
        assert_eq!(
            row.attributes[STRUCTURED_RAW_ATTRIBUTE],
            r#"[req@1 id="7" card="[CARD\]"]"#
        );
    }

    #[test]
    fn a_whole_line_copy_is_not_kept_once_the_rules_changed_a_part_of_the_log() {
        let line = "<34>1 2026-12-11T22:14:15Z host app - - - card 4111111111111111";
        let mut row = log(&[(RAW_ATTRIBUTE, line)], "card 4111111111111111");
        scrub_log(&mut row, &mut hide_passwords_and_cards);
        assert_eq!(row.body.as_deref(), Some("card [CARD]"));
        assert!(!row.attributes.contains_key(RAW_ATTRIBUTE));
        // Nothing hidden: the copy stays as it arrived.
        let mut row = log(&[(RAW_ATTRIBUTE, line)], "a line");
        scrub_log(&mut row, &mut |_| {});
        assert_eq!(row.attributes[RAW_ATTRIBUTE], line);
    }
}
