//! Taking an erased person out of what Security Events wrote about them
//! (`SecurityUserErasureUnnaming.ts`, #10908, #11130, #11230, #11231, #11447).
//!
//! Pure functions matching Node verbatim: only whole values, `"<rule> — <name>"` titles,
//! inline-code values and correlation sentences in descriptions, case grouping keys, kept-event
//! threat-intel stamps, STIX indicator lines, and confidence scores.

use crate::security_entity_risk::score::entity_risk_key;
use crate::security_signals::{
    entity_case_grouping_key, ENRICHMENT_CONFIDENCE_ATTRIBUTE, ENRICHMENT_INDICATOR_ID_ATTRIBUTE,
    ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE, THREAT_INTEL_INDICATOR_TYPES,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// A user the vault named, and what the Hash rule had left in their place (`ErasedName`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ErasedName {
    /// Plaintext user name/email/id as named by the vault.
    pub named: String,
    /// What the Hash rule left in its place (e.g. `[HASHED:...]`, `auth0|[HASHED:...]`).
    pub hashed: String,
}

/// The separator OneUptime puts between a rule's name and the value it grouped on.
pub const TITLE_VALUE_SEPARATOR: &str = " — ";

/// The separator between the values a correlation grouped on.
pub const GROUP_VALUE_PART_SEPARATOR: &str = " / ";

/// How a correlation sentence starts in descriptions.
pub const CORRELATION_SENTENCE_PREFIX: &str = "What happened: ";

/// How a threat intel match's description opens, and the lines after it.
pub const THREAT_INTEL_MATCH_SENTENCE_PREFIX: &str = "Indicator ";
/// Line naming the indicator in a threat-intel description.
pub const THREAT_INTEL_INDICATOR_NAME_PREFIX: &str = "Indicator: ";
/// Line naming the STIX indicator id in a threat-intel description.
pub const THREAT_INTEL_STIX_INDICATOR_PREFIX: &str = "STIX indicator: ";

/// Most values a correlation groups on (`MAX_GROUP_VALUE_PARTS`).
pub const MAX_GROUP_VALUE_PARTS: usize = 3;

const PARAGRAPH_SEPARATOR: &str = "\n\n";

/// A name as a description writes it as inline code (`FeedMarkdown.code(value)`).
pub fn as_description_code(value: &str) -> String {
    FeedMarkdown::code(value).into_string()
}

/// A name as a description's sentence writes it, after other words on its line
/// (`FeedMarkdown.textInLine(value)`).
pub fn as_description_text(value: &str) -> String {
    let rendered = FeedMarkdown::template(&["x ", ""], &[MarkdownArg::Text(value)]).into_string();
    rendered.strip_prefix("x ").unwrap_or(&rendered).to_string()
}

/// `unnameValue`: what a whole value becomes — what the rule left, when it is one of the names.
pub fn unname_value(value: &str, names: &[ErasedName]) -> String {
    match names.iter().find(|n| n.named == value) {
        Some(found) => found.hashed.clone(),
        None => value.to_string(),
    }
}

/// `unnameGroupValue`: the value a detection grouped on, with what the rule left in each name's
/// place (`"alice@example.com / 203.0.113.7"` -> `"[HASHED:...] / 203.0.113.7"`).
pub fn unname_group_value(value: &str, names: &[ErasedName]) -> String {
    if value.is_empty() {
        return String::new();
    }
    let whole = unname_value(value, names);
    if whole != value {
        return whole;
    }
    let parts: Vec<&str> = value.split(GROUP_VALUE_PART_SEPARATOR).collect();
    if parts.len() < 2 {
        return value.to_string();
    }
    let mut changed = false;
    let unnamed: Vec<String> = parts
        .into_iter()
        .map(|part| {
            let replaced = unname_value(part, names);
            if replaced != part {
                changed = true;
            }
            replaced
        })
        .collect();
    if changed {
        unnamed.join(GROUP_VALUE_PART_SEPARATOR)
    } else {
        value.to_string()
    }
}

/// `unnameTitle`: a title OneUptime made as `"<rule> — <name>"` or `"<name>"` alone.
pub fn unname_title(title: &str, names: &[ErasedName]) -> String {
    for name in names {
        if title == name.named {
            return name.hashed.clone();
        }
        let suffix = format!("{TITLE_VALUE_SEPARATOR}{}", name.named);
        if let Some(prefix) = title.strip_suffix(&suffix) {
            return format!("{prefix}{TITLE_VALUE_SEPARATOR}{}", name.hashed);
        }
    }
    let Some(at) = title.rfind(TITLE_VALUE_SEPARATOR) else {
        return title.to_string();
    };
    let value = &title[at + TITLE_VALUE_SEPARATOR.len()..];
    let unnamed = unname_group_value(value, names);
    if unnamed != value {
        format!("{}{TITLE_VALUE_SEPARATOR}{unnamed}", &title[..at])
    } else {
        title.to_string()
    }
}

/// Replaces occurrences of `needle` inside a correlation sentence bounded by `(: |, | / )` on the
/// left and `(, | / | and |\.$)` on the right, matching Node's `correlationValuePattern`.
fn replace_correlation_value(sentence: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || !sentence.contains(needle) {
        return sentence.to_string();
    }
    let mut out = String::with_capacity(sentence.len());
    let mut cursor = 0usize;
    let mut search_from = 0usize;

    while let Some(rel) = sentence[search_from..].find(needle) {
        let start = search_from + rel;
        let end = start + needle.len();
        let before = &sentence[..start];
        let after = &sentence[end..];
        let ok_before = before.ends_with(": ") || before.ends_with(", ") || before.ends_with(" / ");
        let ok_after = after.starts_with(", ")
            || after.starts_with(" / ")
            || after.starts_with(" and ")
            || after == ".";
        if ok_before && ok_after {
            out.push_str(&sentence[cursor..start]);
            out.push_str(replacement);
            cursor = end;
            search_from = end;
        } else {
            // Advance by one UTF-8 character so overlapping starts are never missed.
            let step = sentence[start..].chars().next().map_or(1, char::len_utf8);
            search_from = start + step;
        }
    }

    if cursor == 0 {
        return sentence.to_string();
    }
    out.push_str(&sentence[cursor..]);
    out
}

/// `unnameDescription`: replaces inline-code occurrences and correlation-sentence values.
pub fn unname_description(description: &str, names: &[ErasedName]) -> String {
    if description.is_empty() {
        return String::new();
    }
    let mut result = description.to_string();
    for name in names {
        let named = as_description_code(&name.named);
        if !named.is_empty() {
            let hashed = as_description_code(&name.hashed);
            result = result.replace(&named, &hashed);
        }
    }

    let lines: Vec<String> = result
        .split('\n')
        .map(|line| {
            if !line.starts_with(CORRELATION_SENTENCE_PREFIX) {
                return line.to_string();
            }
            let mut sentence = line.to_string();
            for name in names {
                let named = as_description_text(&name.named);
                if named.is_empty() {
                    continue;
                }
                let hashed = as_description_text(&name.hashed);
                sentence = replace_correlation_value(&sentence, &named, &hashed);
            }
            sentence
        })
        .collect();
    lines.join("\n")
}

/// `getDescriptionNameTexts`: distinct inline-code and inline-text renderings of `names`.
pub fn get_description_name_texts(names: &[ErasedName]) -> (Vec<String>, Vec<String>) {
    let mut code = Vec::new();
    let mut code_seen = HashSet::new();
    let mut text = Vec::new();
    let mut text_seen = HashSet::new();
    for name in names {
        let as_code = as_description_code(&name.named);
        if !as_code.is_empty() && code_seen.insert(as_code.clone()) {
            code.push(as_code);
        }
        let as_text = as_description_text(&name.named);
        if !as_text.is_empty() && text_seen.insert(as_text.clone()) {
            text.push(as_text);
        }
    }
    (code, text)
}

/// `unnameGroupingKey`: case grouping key (`entity:<key>` or multi-part correlation key).
pub fn unname_grouping_key(key: &str, names: &[ErasedName]) -> String {
    for name in names {
        if key == entity_case_grouping_key(&name.named) {
            return entity_case_grouping_key(&name.hashed);
        }
    }
    let prefix = entity_case_grouping_key("");
    let Some(rest) = key.strip_prefix(&prefix) else {
        return key.to_string();
    };
    let parts: Vec<&str> = rest.split(GROUP_VALUE_PART_SEPARATOR).collect();
    if parts.len() < 2 {
        return key.to_string();
    }
    let mut changed = false;
    let unnamed: Vec<String> = parts
        .into_iter()
        .map(|part| {
            if let Some(name) = names.iter().find(|c| entity_risk_key(&c.named) == part) {
                changed = true;
                entity_risk_key(&name.hashed)
            } else {
                part.to_string()
            }
        })
        .collect();
    if changed {
        format!("{prefix}{}", unnamed.join(GROUP_VALUE_PART_SEPARATOR))
    } else {
        key.to_string()
    }
}

/// `getErasedRiskKeys`: distinct non-empty entity risk keys of `names`.
pub fn get_erased_risk_keys(names: &[ErasedName]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for name in names {
        let key = entity_risk_key(&name.named);
        if !key.is_empty() && seen.insert(key.clone()) {
            out.push(key);
        }
    }
    out
}

/// `unnameJson`: replaces every whole string value equal to one of `names` at any depth.
pub fn unname_json(value: &Value, names: &[ErasedName]) -> (Value, bool) {
    let mut changed = false;
    let next = visit_unname_json(value, names, false, &mut changed);
    if changed {
        (next, true)
    } else {
        (value.clone(), false)
    }
}

/// `unnameJsonMarkdown`: replaces whole values AND inline-code/correlation-sentence values in
/// strings at any depth (for playbook run `stepResults`).
pub fn unname_json_markdown(value: &Value, names: &[ErasedName]) -> (Value, bool) {
    let mut changed = false;
    let next = visit_unname_json(value, names, true, &mut changed);
    if changed {
        (next, true)
    } else {
        (value.clone(), false)
    }
}

fn visit_unname_json(
    value: &Value,
    names: &[ErasedName],
    also_markdown: bool,
    changed: &mut bool,
) -> Value {
    match value {
        Value::String(s) => {
            let replaced = if also_markdown {
                let whole = unname_value(s, names);
                unname_description(&whole, names)
            } else {
                unname_value(s, names)
            };
            if replaced != *s {
                *changed = true;
                Value::String(replaced)
            } else {
                Value::String(s.clone())
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| visit_unname_json(item, names, also_markdown, changed))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(
                    k.clone(),
                    visit_unname_json(v, names, also_markdown, changed),
                );
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Strips trailing `" (<digits/commas/dots> event[s])"` matching `EVENT_COUNT_SUFFIX`.
fn strip_event_count_suffix(value: &str) -> &str {
    let Some(without_paren) = value.strip_suffix(')') else {
        return value;
    };
    let without_word = without_paren
        .strip_suffix(" events")
        .or_else(|| without_paren.strip_suffix(" event"));
    let Some(before_word) = without_word else {
        return value;
    };
    let Some(open) = before_word.rfind(" (") else {
        return value;
    };
    let num = &before_word[open + 2..];
    if num.is_empty() {
        return value;
    }
    let bytes = num.as_bytes();
    if !bytes[0].is_ascii_digit()
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_digit() || b == b',' || b == b'.')
    {
        return value;
    }
    &before_word[..open]
}

/// `getTitleValueCandidates`: whatever follows each `" — "`, with and without trailing event count.
pub fn get_title_value_candidates(title: &str) -> Vec<String> {
    if title.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut from = 0usize;
    while let Some(rel) = title[from..].find(TITLE_VALUE_SEPARATOR) {
        let at = from + rel;
        let value = &title[at + TITLE_VALUE_SEPARATOR.len()..];
        for cand in [value, strip_event_count_suffix(value)] {
            if !cand.is_empty() && seen.insert(cand.to_string()) {
                out.push(cand.to_string());
            }
        }
        from = at + 1;
    }
    out
}

/// `getGroupValueCandidates`: every permutation of `name` and 1..`max_parts-1` distinct `others`.
pub fn get_group_value_candidates(name: &str, others: &[String], max_parts: usize) -> Vec<String> {
    if name.is_empty() {
        return Vec::new();
    }
    let mut unique_others = Vec::new();
    let mut seen_others = HashSet::new();
    for other in others {
        if !other.is_empty() && other != name && seen_others.insert(other.clone()) {
            unique_others.push(other.clone());
        }
    }
    let max_parts = max_parts.max(2);
    let mut pool = Vec::with_capacity(unique_others.len() + 1);
    pool.push(name.to_string());
    pool.extend(unique_others);

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut current = Vec::new();
    let mut used = vec![false; pool.len()];

    fn arrange(
        name: &str,
        pool: &[String],
        max_parts: usize,
        used: &mut [bool],
        current: &mut Vec<String>,
        seen: &mut HashSet<String>,
        out: &mut Vec<String>,
    ) {
        if current.len() >= 2 && current.iter().any(|p| p == name) {
            let joined = current.join(GROUP_VALUE_PART_SEPARATOR);
            if seen.insert(joined.clone()) {
                out.push(joined);
            }
        }
        if current.len() >= max_parts {
            return;
        }
        for i in 0..pool.len() {
            if used[i] {
                continue;
            }
            used[i] = true;
            current.push(pool[i].clone());
            arrange(name, pool, max_parts, used, current, seen, out);
            current.pop();
            used[i] = false;
        }
    }

    arrange(
        name,
        &pool,
        max_parts,
        &mut used,
        &mut current,
        &mut seen,
        &mut out,
    );
    out
}

/// Matches `(<type>, confidence <digits>)` at `start` in `text`, returning `(end_index, type_str)`.
fn match_indicator_confidence_at(text: &str, start: usize) -> Option<(usize, &'static str)> {
    let rest = text.get(start..)?;
    let after_open = rest.strip_prefix('(')?;
    let matched_type = THREAT_INTEL_INDICATOR_TYPES
        .iter()
        .copied()
        .chain(std::iter::once("indicator"))
        .find(|ty| after_open.starts_with(ty))?;
    let after_type = &after_open[matched_type.len()..];
    let after_label = after_type.strip_prefix(", confidence ")?;
    let digit_len = after_label
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digit_len == 0 {
        return None;
    }
    let after_digits = &after_label[digit_len..];
    if !after_digits.starts_with(')') {
        return None;
    }
    let total_len = 1 + matched_type.len() + ", confidence ".len() + digit_len + 1;
    Some((start + total_len, matched_type))
}

/// `withoutIndicatorConfidence`: `"(email-addr, confidence 80)"` -> `"(email-addr)"`.
pub fn without_indicator_confidence(text: &str) -> String {
    if text.is_empty() || !text.contains(", confidence ") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if let Some((end, ty)) = match_indicator_confidence_at(text, i) {
                out.push_str(&text[cursor..i]);
                out.push('(');
                out.push_str(ty);
                out.push(')');
                cursor = end;
                i = end;
                continue;
            }
        }
        i += 1;
    }
    if cursor == 0 {
        return text.to_string();
    }
    out.push_str(&text[cursor..]);
    out
}

/// `getIndicatorConfidenceTexts`: distinct `(<type>, confidence <digits>)` substrings in `text`.
pub fn get_indicator_confidence_texts(text: &str) -> Vec<String> {
    if text.is_empty() || !text.contains(", confidence ") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if let Some((end, _)) = match_indicator_confidence_at(text, i) {
                let matched = text[i..end].to_string();
                if seen.insert(matched.clone()) {
                    out.push(matched);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn get_match_value_of<'a>(first_paragraph: &str, names: &'a [ErasedName]) -> Option<&'a str> {
    for name in names {
        for value in [name.named.as_str(), name.hashed.as_str()] {
            if !value.is_empty()
                && first_paragraph.starts_with(&format!(
                    "{THREAT_INTEL_MATCH_SENTENCE_PREFIX}{} (",
                    as_description_code(value)
                ))
            {
                return Some(&name.hashed);
            }
        }
    }
    None
}

/// `isThreatIntelMatchOf`: whether a description is OneUptime's of a threat intel match on one of
/// `names`.
pub fn is_threat_intel_match_of(description: &str, names: &[ErasedName]) -> bool {
    if description.is_empty() {
        return false;
    }
    let first = description.split(PARAGRAPH_SEPARATOR).next().unwrap_or("");
    get_match_value_of(first, names).is_some()
}

/// `unnameThreatIntelDescription`: takes the feed's indicator id, name, and confidence out of a
/// threat intel detection/case description about one of `names`.
pub fn unname_threat_intel_description(
    description: &str,
    names: &[ErasedName],
    erased_indicator_id_of: impl Fn(&str) -> String,
) -> String {
    if description.is_empty() {
        return String::new();
    }
    let paragraphs: Vec<&str> = description.split(PARAGRAPH_SEPARATOR).collect();
    let first = paragraphs.first().copied().unwrap_or("");
    let Some(value) = get_match_value_of(first, names) else {
        return description.to_string();
    };
    let erased_id = erased_indicator_id_of(value);
    let mut next_paragraphs = Vec::with_capacity(paragraphs.len());
    next_paragraphs.push(without_indicator_confidence(first));
    for paragraph in paragraphs.iter().skip(1) {
        if paragraph.starts_with(THREAT_INTEL_INDICATOR_NAME_PREFIX) {
            continue;
        }
        if paragraph.starts_with(THREAT_INTEL_STIX_INDICATOR_PREFIX) {
            next_paragraphs.push(format!(
                "{THREAT_INTEL_STIX_INDICATOR_PREFIX}{}",
                as_description_code(&erased_id)
            ));
        } else {
            next_paragraphs.push((*paragraph).to_string());
        }
    }
    next_paragraphs.join(PARAGRAPH_SEPARATOR)
}

/// `getStixIndicatorIdOf`: `^STIX indicator: (indicator--[^\s`]+)\s*$` over lines of `text`.
pub fn get_stix_indicator_id_of(text: &str) -> Option<String> {
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some(rest) = line.strip_prefix(THREAT_INTEL_STIX_INDICATOR_PREFIX) else {
            continue;
        };
        if !rest.starts_with("indicator--") {
            continue;
        }
        let id_len = rest
            .char_indices()
            .find(|&(_, ch)| ch.is_whitespace() || ch == '`')
            .map_or(rest.len(), |(idx, _)| idx);
        if id_len <= "indicator--".len() {
            continue;
        }
        if rest[id_len..].chars().all(char::is_whitespace) {
            return Some(rest[..id_len].to_string());
        }
    }
    None
}

/// `withErasedStixIndicator`: replaces `"STIX indicator: <stix_id>"` with
/// `"STIX indicator: <erased_id>"`.
pub fn with_erased_stix_indicator(text: &str, stix_id: &str, erased_id: &str) -> String {
    if text.is_empty() || stix_id.is_empty() {
        return text.to_string();
    }
    let stated = format!("{THREAT_INTEL_STIX_INDICATOR_PREFIX}{stix_id}");
    let replacement = format!("{THREAT_INTEL_STIX_INDICATOR_PREFIX}{erased_id}");
    text.replace(&stated, &replacement)
}

fn as_enriched_value(value: &str) -> String {
    value.trim().to_lowercase()
}

fn get_stamped_name_of<'a>(stamp: &str, names: &'a [ErasedName]) -> Option<&'a ErasedName> {
    if let Some(exact) = names.iter().find(|n| n.named == stamp || n.hashed == stamp) {
        return Some(exact);
    }
    let canon = as_enriched_value(stamp);
    names.iter().find(|n| as_enriched_value(&n.named) == canon)
}

/// `unnameKeptEventStamps`: rewrites `threat.indicator_value` and `threat.indicator_id`, and
/// removes `threat.confidence`, on kept events inside `matchedEvents`.
pub fn unname_kept_event_stamps(
    matched_events: &Value,
    names: &[ErasedName],
    erased_indicator_id_of: impl Fn(&str) -> String,
) -> (Value, bool) {
    let Some(obj) = matched_events.as_object() else {
        return (matched_events.clone(), false);
    };
    let Some(events) = obj.get("events").and_then(Value::as_array) else {
        return (matched_events.clone(), false);
    };

    let mut changed = false;
    let mut kept = Vec::with_capacity(events.len());

    for event in events {
        let Some(event_obj) = event.as_object() else {
            kept.push(event.clone());
            continue;
        };
        let Some(attrs) = event_obj.get("attributes").and_then(Value::as_object) else {
            kept.push(event.clone());
            continue;
        };
        let Some(stamp) = attrs
            .get(ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            kept.push(event.clone());
            continue;
        };
        let Some(name) = get_stamped_name_of(stamp, names) else {
            kept.push(event.clone());
            continue;
        };
        let indicator_id = erased_indicator_id_of(&name.hashed);
        if attrs
            .get(ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE)
            .and_then(Value::as_str)
            == Some(name.hashed.as_str())
            && attrs
                .get(ENRICHMENT_INDICATOR_ID_ATTRIBUTE)
                .and_then(Value::as_str)
                == Some(indicator_id.as_str())
            && !attrs.contains_key(ENRICHMENT_CONFIDENCE_ATTRIBUTE)
        {
            kept.push(event.clone());
            continue;
        }

        changed = true;
        let mut stamped = Map::with_capacity(attrs.len());
        for (k, v) in attrs {
            if k == ENRICHMENT_CONFIDENCE_ATTRIBUTE {
                continue;
            }
            stamped.insert(k.clone(), v.clone());
        }
        stamped.insert(
            ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE.to_string(),
            Value::String(name.hashed.clone()),
        );
        stamped.insert(
            ENRICHMENT_INDICATOR_ID_ATTRIBUTE.to_string(),
            Value::String(indicator_id),
        );
        let mut next_event = event_obj.clone();
        next_event.insert("attributes".to_string(), Value::Object(stamped));
        kept.push(Value::Object(next_event));
    }

    if !changed {
        return (matched_events.clone(), false);
    }
    let mut next = obj.clone();
    next.insert("events".to_string(), Value::Array(kept));
    (Value::Object(next), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_names() -> Vec<ErasedName> {
        vec![ErasedName {
            named: "alice@example.com".to_string(),
            hashed: "[HASHED:0123456789abcdef]".to_string(),
        }]
    }

    #[test]
    fn titles_group_values_and_grouping_keys_unname_single_and_correlation_values() {
        let names = sample_names();
        assert_eq!(
            unname_group_value("alice@example.com / 203.0.113.7", &names),
            "[HASHED:0123456789abcdef] / 203.0.113.7"
        );
        assert_eq!(
            unname_title("Brute Force — alice@example.com", &names),
            "Brute Force — [HASHED:0123456789abcdef]"
        );
        assert_eq!(
            unname_title("Correlation — alice@example.com / 203.0.113.7", &names),
            "Correlation — [HASHED:0123456789abcdef] / 203.0.113.7"
        );
        assert_eq!(
            unname_grouping_key("entity:alice@example.com / 203.0.113.7", &names),
            "entity:[hashed:0123456789abcdef] / 203.0.113.7"
        );
    }

    #[test]
    fn descriptions_replace_inline_code_and_correlation_sentences_without_touching_prose() {
        let names = sample_names();
        let desc = "Observables: `alice@example.com`, `203.0.113.7`\n\
                    What happened: First principalUser in 7 days: alice@example.com, bob and 2 more.\n\
                    Analyst note: alice@example.com was contacted.";
        let out = unname_description(desc, &names);
        let expected_hashed = as_description_text(&names[0].hashed);
        assert!(out.contains("Observables: `[HASHED:0123456789abcdef]`, `203.0.113.7`"));
        assert!(out.contains(&format!(
            "What happened: First principalUser in 7 days: {expected_hashed}, bob and 2 more."
        )));
        assert!(out.contains("Analyst note: alice@example.com was contacted."));
    }

    #[test]
    fn threat_intel_description_and_kept_stamps_remove_indicator_and_confidence() {
        let names = sample_names();
        let desc = "Indicator `alice@example.com` (email-addr, confidence 85) from feed.\n\n\
                    Indicator: Compromised executive email\n\n\
                    STIX indicator: `indicator--11111111-2222-3333-4444-555555555555`";
        let unnamed = unname_description(desc, &names);
        let rewritten = unname_threat_intel_description(&unnamed, &names, |_| {
            "[INDICATOR:abcd1234ef567890]".to_string()
        });
        assert_eq!(
            rewritten,
            "Indicator `[HASHED:0123456789abcdef]` (email-addr) from feed.\n\n\
             STIX indicator: `[INDICATOR:abcd1234ef567890]`"
        );

        let alert_desc = "Indicator alice@example.com (email-addr, confidence 85) matched.\n\n\
                          STIX indicator: indicator--11111111-2222-3333-4444-555555555555";
        assert_eq!(
            get_stix_indicator_id_of(alert_desc).as_deref(),
            Some("indicator--11111111-2222-3333-4444-555555555555")
        );
        assert_eq!(
            get_indicator_confidence_texts(alert_desc),
            vec!["(email-addr, confidence 85)"]
        );

        let kept = json!({
            "events": [{
                "attributes": {
                    "threat.indicator_value": "ALICE@example.com",
                    "threat.indicator_id": "indicator--abc",
                    "threat.confidence": "85",
                    "threat.feed": "Corp"
                }
            }]
        });
        let (rewritten_kept, changed) = unname_kept_event_stamps(&kept, &names, |_| {
            "[INDICATOR:abcd1234ef567890]".to_string()
        });
        assert!(changed);
        let attrs = &rewritten_kept["events"][0]["attributes"];
        assert_eq!(attrs["threat.indicator_value"], "[HASHED:0123456789abcdef]");
        assert_eq!(attrs["threat.indicator_id"], "[INDICATOR:abcd1234ef567890]");
        assert!(attrs.get("threat.confidence").is_none());
        assert_eq!(attrs["threat.feed"], "Corp");
    }

    #[test]
    fn title_and_group_value_candidates_match_node() {
        assert_eq!(
            get_title_value_candidates(
                "[Detection] Rule — alice@example.com / 1.2.3.4 (12 events)"
            ),
            vec![
                "alice@example.com / 1.2.3.4 (12 events)",
                "alice@example.com / 1.2.3.4"
            ]
        );
        let cands = get_group_value_candidates(
            "alice@example.com",
            &["203.0.113.7".to_string()],
            MAX_GROUP_VALUE_PARTS,
        );
        assert!(cands.contains(&"alice@example.com / 203.0.113.7".to_string()));
        assert!(cands.contains(&"203.0.113.7 / alice@example.com".to_string()));
    }

    #[test]
    fn edge_cases_cover_empty_unmatched_and_already_erased_inputs() {
        let names = sample_names();
        assert_eq!(unname_group_value("", &names), "");
        assert_eq!(unname_group_value("bob / 1.2.3.4", &names), "bob / 1.2.3.4");
        assert_eq!(unname_title("alice@example.com", &names), names[0].hashed);
        assert_eq!(unname_title("No separator", &names), "No separator");
        assert_eq!(
            unname_title("Rule — bob / 1.2.3.4", &names),
            "Rule — bob / 1.2.3.4"
        );

        // Correlation sentence non-boundary match stays untouched; trailing period & " / " & " and " match
        assert_eq!(unname_description("", &names), "");
        let corr = "What happened: saw alice@example.com-extra, and x / alice@example.com.\n\
                    What happened: user: alice@example.com and bob.";
        let out = unname_description(corr, &names);
        assert!(out.contains("alice@example.com-extra"));
        assert!(out.contains(&format!("x / {}.", as_description_text(&names[0].hashed))));
        assert!(out.contains(&format!(
            "user: {} and bob.",
            as_description_text(&names[0].hashed)
        )));

        // Grouping keys: non-entity prefix, single part, unchanged multi-part
        assert_eq!(
            unname_grouping_key("other:alice@example.com", &names),
            "other:alice@example.com"
        );
        assert_eq!(unname_grouping_key("entity:bob", &names), "entity:bob");
        assert_eq!(
            unname_grouping_key("entity:bob / 1.2.3.4", &names),
            "entity:bob / 1.2.3.4"
        );

        // JSON & JSON markdown unchanged paths
        let unchanged = json!({"a": "bob", "b": 42, "c": [true, "carol"]});
        assert!(!unname_json(&unchanged, &names).1);
        assert!(!unname_json_markdown(&unchanged, &names).1);
        let md_json = json!({"msg": "Saw `alice@example.com`."});
        let (md_out, md_changed) = unname_json_markdown(&md_json, &names);
        assert!(md_changed);
        assert_eq!(md_out["msg"], "Saw `[HASHED:0123456789abcdef]`.");

        // Event count suffix variations & empty title / empty group value candidates
        assert!(get_title_value_candidates("").is_empty());
        assert!(get_group_value_candidates("", &["a".to_string()], 3).is_empty());
        assert_eq!(
            get_title_value_candidates("Rule — alice (1 event)"),
            vec!["alice (1 event)", "alice"]
        );
        assert_eq!(
            get_title_value_candidates("Rule — alice (many events)"),
            vec!["alice (many events)"]
        );
        assert_eq!(
            get_title_value_candidates("Rule — alice (events)"),
            vec!["alice (events)"]
        );

        // Confidence & STIX edge cases
        assert_eq!(without_indicator_confidence(""), "");
        assert_eq!(
            without_indicator_confidence("(email-addr, confidence )"),
            "(email-addr, confidence )"
        );
        assert_eq!(
            without_indicator_confidence("(email-addr, confidence 80x)"),
            "(email-addr, confidence 80x)"
        );
        assert!(get_indicator_confidence_texts("no confidence here").is_empty());
        assert!(!is_threat_intel_match_of("", &names));
        assert_eq!(
            unname_threat_intel_description("", &names, |_| String::new()),
            ""
        );
        assert_eq!(
            unname_threat_intel_description("Unrelated paragraph", &names, |_| String::new()),
            "Unrelated paragraph"
        );
        assert!(get_stix_indicator_id_of(
            "STIX indicator: indicator--\nSTIX indicator: indicator--abc extra"
        )
        .is_none());
        assert_eq!(with_erased_stix_indicator("", "indicator--1", "id"), "");
        assert_eq!(with_erased_stix_indicator("text", "", "id"), "text");

        // Kept event stamps: non-object, missing events, non-object event, missing attrs, already-erased
        assert!(!unname_kept_event_stamps(&json!([]), &names, |_| "x".to_string()).1);
        assert!(!unname_kept_event_stamps(&json!({}), &names, |_| "x".to_string()).1);
        let already = json!({
            "events": [
                "not-an-object",
                {},
                {"attributes": {}},
                {"attributes": {"threat.indicator_value": "other@example.com"}},
                {"attributes": {
                    "threat.indicator_value": "[HASHED:0123456789abcdef]",
                    "threat.indicator_id": "[INDICATOR:1111222233334444]"
                }}
            ]
        });
        assert!(
            !unname_kept_event_stamps(&already, &names, |_| "[INDICATOR:1111222233334444]"
                .to_string())
            .1
        );
    }
}
