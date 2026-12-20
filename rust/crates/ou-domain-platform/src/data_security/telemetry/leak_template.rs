//! A telemetry record's text as a template: what the code wrote, never what it wrote it with
//! (Node's `Utils/DataSecurity/TelemetryLeakTemplate.ts` and `normalizeLogBodyToErrorPattern`
//! from `Utils/Telemetry/LogErrorPattern.ts` at `9d77202ce4e`).
//!
//! Pure: run inside OneUptime by the locator that reads the records. What it returns is all of a
//! record's text that ever leaves OneUptime.

use super::code_words::{holds_japanese, is_code_word, japanese_word_parts, WordPart, WordPlace};
use ou_ai::insight_scan::log_pattern::{LOG_ERROR_PATTERN_MAX_LENGTH, LOG_ERROR_PATTERN_RULES};
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::text_scanner::{
    find_sensitive_values_with, Scanner, ScannerOptions, TextMatch, TextScanOptions,
};
use ou_database_agent::js::{js_trim, utf16_prefix};
use regex_automata::meta::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// Most of a text a template is made from (`MAX_TEMPLATE_SOURCE_LENGTH`).
pub const MAX_TEMPLATE_SOURCE_LENGTH: usize = 4_096;
/// Longest template kept (`MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH`).
pub const MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH: usize = 240;
/// Longest type name in a placeholder (`MAX_PLACEHOLDER_NAME_LENGTH`).
const MAX_PLACEHOLDER_NAME_LENGTH: usize = 60;

/// Placeholder for a value no detector named, or one that differed across records
/// (`VALUE_PLACEHOLDER`).
pub const VALUE_PLACEHOLDER: &str = "<value>";

const SLOT_START: char = '\u{E000}';
const SLOT_END: char = '\u{E001}';

const MESSAGE_FIELDS_LIST: &[&str] = &[
    "msg",
    "message",
    "event",
    "@m",
    "@mt",
    "messagetemplate",
    "log",
    "text",
    "level",
    "lvl",
    "severity",
    "logger",
    "loggername",
    "logger_name",
    "caller",
    "module",
    "component",
];

fn message_fields() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| MESSAGE_FIELDS_LIST.iter().copied().collect())
}

struct CompiledPatterns {
    error_rules: Vec<(Regex, &'static str)>,
    slot: Regex,
    broken_slot: Regex,
    address_like: Regex,
    masked_like: Regex,
    quoted_placeholder: Regex,
    kv_field: Regex,
    code_word: Regex,
    angle_tag: Regex,
    template_word: Regex,
    template_piece: Regex,
    placeholder_word: Regex,
    slot_word: Regex,
    leading_punct: Regex,
    trailing_punct: Regex,
    name_separators: Regex,
}

fn patterns() -> Option<&'static CompiledPatterns> {
    static PATTERNS: OnceLock<Option<CompiledPatterns>> = OnceLock::new();
    PATTERNS
        .get_or_init(|| {
            let mut error_rules = Vec::with_capacity(LOG_ERROR_PATTERN_RULES.len());
            for rule in &LOG_ERROR_PATTERN_RULES {
                error_rules.push((Regex::new(rule.pattern).ok()?, rule.replacement));
            }
            Some(CompiledPatterns {
                error_rules,
                slot: Regex::new("\u{E000}([a-z]+)\u{E001}").ok()?,
                broken_slot: Regex::new("[\u{E000}\u{E001}][a-z]*").ok()?,
                address_like: Regex::new(
                    r#"[^\s@"'<>(){}\[\],;=]+@[^\s@"'<>(){}\[\],;=]+\.[^\s@"'<>(){}\[\],;=]+"#,
                )
                .ok()?,
                masked_like: Regex::new(r#"[^\s"'<>(){}\[\],;=]*\*{2,}[^\s"'<>(){}\[\],;=]*"#)
                    .ok()?,
                quoted_placeholder: Regex::new(r#""(<[^"<>]+>)""#).ok()?,
                kv_field: Regex::new(r#"(^|\s)([A-Za-z_@][\w.@-]*)=("(?:[^"\\]|\\.)*"|\S+)"#)
                    .ok()?,
                code_word: Regex::new(r"\p{L}{2,}").ok()?,
                angle_tag: Regex::new(r"<[^<>]*>").ok()?,
                template_word: Regex::new(r"(?:<[^<>]*>|[^\s<]|<)+").ok()?,
                template_piece: Regex::new(r"<[^<>]{1,64}>|[\p{L}\p{N}]+(?:['’._-][\p{L}\p{N}]+)*")
                    .ok()?,
                placeholder_word: Regex::new(r"^<[^<>]+>$").ok()?,
                slot_word: Regex::new("^\u{E000}[a-z]+\u{E001}$").ok()?,
                leading_punct: Regex::new(r#"^[("'\[{]*"#).ok()?,
                trailing_punct: Regex::new(r#"[)"'\]\},.:;!?]*$"#).ok()?,
                name_separators: Regex::new(r"[._\-/:]+").ok()?,
            })
        })
        .as_ref()
}

fn replace_all_literal(re: &Regex, text: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    for m in re.find_iter(text) {
        out.push_str(&text[last..m.start()]);
        out.push_str(replacement);
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Collapses one raw log body to its error pattern (`normalizeLogBodyToErrorPattern`).
pub fn normalize_log_body_to_error_pattern(body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    let Some(pats) = patterns() else {
        return String::new();
    };
    let mut normalized = body.to_string();
    for (re, replacement) in &pats.error_rules {
        normalized = replace_all_literal(re, &normalized, replacement);
    }
    let trimmed = js_trim(&normalized).to_string();
    if trimmed.encode_utf16().count() > LOG_ERROR_PATTERN_MAX_LENGTH {
        js_trim(utf16_prefix(&trimmed, LOG_ERROR_PATTERN_MAX_LENGTH)).to_string()
    } else {
        trimmed
    }
}

fn slot_name(index: usize) -> String {
    let mut chars: Vec<char> = Vec::new();
    let mut rest = index as isize;
    loop {
        let letter = (b'a' + (rest.rem_euclid(26) as u8)) as char;
        chars.push(letter);
        rest = (rest / 26) - 1;
        if rest < 0 {
            break;
        }
    }
    chars.into_iter().rev().collect()
}

/// A data type's name as it stands in a template: `<Email address>` (`toTypePlaceholder`).
pub fn to_type_placeholder(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|ch| {
            if matches!(ch, '<' | '>' | '\r' | '\n' | '\t') {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = utf16_prefix(&collapsed, MAX_PLACEHOLDER_NAME_LENGTH);
    if clean.is_empty() {
        VALUE_PLACEHOLDER.to_string()
    } else {
        format!("<{clean}>")
    }
}

fn find_values(text: &str, custom_detectors: &[DataTypeDetector]) -> Vec<TextMatch> {
    let scanner = if custom_detectors.is_empty() {
        Scanner::built_in().clone()
    } else {
        Scanner::new(ScannerOptions {
            custom_detectors: custom_detectors.to_vec(),
            ..ScannerOptions::default()
        })
    };
    let mut matches = find_sensitive_values_with(text, &scanner, &TextScanOptions::default());
    matches.sort_by(|left, right| {
        left.start
            .cmp(&right.start)
            .then_with(|| right.end.cmp(&left.end))
    });
    let mut kept = Vec::new();
    let mut end = 0usize;
    for m in matches {
        if m.start >= end && m.end > m.start {
            end = m.end;
            kept.push(m);
        }
    }
    kept
}

fn slice_u16(units: &[u16], start: usize, end: usize) -> String {
    let s = start.min(units.len());
    let e = end.min(units.len()).max(s);
    String::from_utf16_lossy(&units[s..e])
}

fn slot_values<F>(
    text: &str,
    custom_detectors: &[DataTypeDetector],
    name_of: &F,
) -> (String, HashMap<String, String>)
where
    F: Fn(&str) -> String,
{
    let matches = find_values(text, custom_detectors);
    if matches.is_empty() {
        return (text.to_string(), HashMap::new());
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut placeholders: HashMap<String, String> = HashMap::new();
    let mut slotted = String::with_capacity(text.len());
    let mut position = 0usize;
    for m in matches {
        let name = slot_name(placeholders.len());
        placeholders.insert(name.clone(), to_type_placeholder(&name_of(&m.data_type_id)));
        slotted.push_str(&slice_u16(&units, position, m.start));
        slotted.push(SLOT_START);
        slotted.push_str(&name);
        slotted.push(SLOT_END);
        position = m.end;
    }
    slotted.push_str(&slice_u16(&units, position, units.len()));
    (slotted, placeholders)
}

fn replace_slots(text: &str, placeholders: &HashMap<String, String>) -> String {
    let Some(pats) = patterns() else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    let mut caps = pats.slot.create_captures();
    let mut pos = 0usize;
    while pos < text.len() {
        let input = regex_automata::Input::new(text).span(pos..text.len());
        pats.slot.captures(input, &mut caps);
        let Some(whole) = caps.get_match() else {
            break;
        };
        out.push_str(&text[last..whole.start()]);
        let name = caps
            .get_group(1)
            .map(|span| &text[span.start..span.end])
            .unwrap_or_default();
        let replacement = placeholders
            .get(name)
            .map(String::as_str)
            .unwrap_or(VALUE_PLACEHOLDER);
        out.push_str(replacement);
        last = whole.end();
        pos = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

fn is_placeholder(text: &str) -> bool {
    let Some(pats) = patterns() else {
        return false;
    };
    pats.placeholder_word.is_match(js_trim(text)) || pats.slot_word.is_match(text)
}

fn mask_json_value(value: Value, key: Option<&str>) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| mask_json_value(item, key))
                .collect(),
        ),
        Value::Object(map) => {
            let mut masked = Map::with_capacity(map.len());
            for (child_key, child) in map {
                let child_masked = mask_json_value(child, Some(&child_key));
                masked.insert(child_key, child_masked);
            }
            Value::Object(masked)
        }
        Value::String(text) => {
            if key.is_some_and(|k| message_fields().contains(k.to_lowercase().as_str())) {
                return Value::String(text);
            }
            if is_placeholder(&text) {
                Value::String(text)
            } else {
                Value::String(VALUE_PLACEHOLDER.to_string())
            }
        }
        Value::Null => Value::Null,
        Value::Bool(_) | Value::Number(_) => Value::String(VALUE_PLACEHOLDER.to_string()),
    }
}

fn mask_structured_line(slotted: &str) -> Option<String> {
    let pats = patterns()?;
    let trimmed = js_trim(slotted);
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            let masked_val = mask_json_value(Value::Object(map), None);
            if let Ok(serialized) = serde_json::to_string(&masked_val) {
                let mut out = String::with_capacity(serialized.len());
                let mut last = 0usize;
                let mut caps = pats.quoted_placeholder.create_captures();
                let mut pos = 0usize;
                while pos < serialized.len() {
                    let input = regex_automata::Input::new(&serialized).span(pos..serialized.len());
                    pats.quoted_placeholder.captures(input, &mut caps);
                    let Some(whole) = caps.get_match() else {
                        break;
                    };
                    out.push_str(&serialized[last..whole.start()]);
                    if let Some(inner) = caps.get_group(1) {
                        out.push_str(&serialized[inner.start..inner.end]);
                    }
                    last = whole.end();
                    pos = whole.end();
                }
                out.push_str(&serialized[last..]);
                return Some(out);
            }
        }
    }

    let mut count = 0usize;
    let mut out = String::with_capacity(slotted.len());
    let mut last = 0usize;
    let mut caps = pats.kv_field.create_captures();
    let mut pos = 0usize;
    while pos < slotted.len() {
        let input = regex_automata::Input::new(slotted).span(pos..slotted.len());
        pats.kv_field.captures(input, &mut caps);
        let Some(whole) = caps.get_match() else {
            break;
        };
        count += 1;
        out.push_str(&slotted[last..whole.start()]);
        let lead = caps
            .get_group(1)
            .map(|s| &slotted[s.start..s.end])
            .unwrap_or_default();
        let key = caps
            .get_group(2)
            .map(|s| &slotted[s.start..s.end])
            .unwrap_or_default();
        let val = caps
            .get_group(3)
            .map(|s| &slotted[s.start..s.end])
            .unwrap_or_default();
        if message_fields().contains(key.to_lowercase().as_str()) {
            out.push_str(lead);
            out.push_str(key);
            out.push('=');
            out.push_str(val);
        } else {
            let bare = val
                .strip_prefix('"')
                .unwrap_or(val)
                .strip_suffix('"')
                .unwrap_or(val);
            out.push_str(lead);
            out.push_str(key);
            out.push('=');
            if is_placeholder(bare) {
                out.push_str(bare);
            } else {
                out.push_str(VALUE_PLACEHOLDER);
            }
        }
        last = whole.end();
        pos = whole.end();
    }
    out.push_str(&slotted[last..]);
    (count >= 2).then_some(out)
}

fn has_code_word(template: &str) -> bool {
    let Some(pats) = patterns() else {
        return false;
    };
    let stripped = replace_all_literal(&pats.angle_tag, template, " ");
    pats.code_word.is_match(&stripped)
}

/// Converts a telemetry text (log body, exception message, span name, metric name, page) into a
/// value-free template (`buildTelemetryLeakTemplate`), or `""` when nothing of it is the code's
/// own words.
pub fn build_telemetry_leak_template<F>(
    text: &str,
    custom_detectors: &[DataTypeDetector],
    name_of: &F,
) -> String
where
    F: Fn(&str) -> String,
{
    if js_trim(text).is_empty() {
        return String::new();
    }
    let Some(pats) = patterns() else {
        return String::new();
    };
    let source = utf16_prefix(text, MAX_TEMPLATE_SOURCE_LENGTH);
    let (slotted_text, placeholders) = slot_values(source, custom_detectors, name_of);
    let structured = mask_structured_line(&slotted_text);
    let normalized =
        normalize_log_body_to_error_pattern(structured.as_deref().unwrap_or(&slotted_text));
    let mut template = replace_slots(&normalized, &placeholders);
    template = replace_all_literal(&pats.broken_slot, &template, VALUE_PLACEHOLDER);

    let (again_text, again_placeholders) = slot_values(&template, custom_detectors, name_of);
    template = replace_slots(&again_text, &again_placeholders);
    template = replace_all_literal(&pats.address_like, &template, VALUE_PLACEHOLDER);
    template = replace_all_literal(&pats.masked_like, &template, VALUE_PLACEHOLDER);

    let cleaned: String = template
        .chars()
        .map(|ch| {
            if (ch as u32) <= 0x1f || ch == '\u{7f}' {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let mut template = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if template.encode_utf16().count() > MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH {
        let cut = utf16_prefix(&template, MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH - 1).trim_end();
        template = format!("{cut}…");
    }

    if has_code_word(&template) {
        template
    } else {
        String::new()
    }
}

/// Splits a template into words, keeping `<...>` placeholders whole (`splitTemplateWords`).
pub fn split_template_words(template: &str) -> Vec<&str> {
    let Some(pats) = patterns() else {
        return Vec::new();
    };
    pats.template_word
        .find_iter(template)
        .map(|m| &template[m.start()..m.end()])
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum WordMask {
    Kept = 0,
    Word = 1,
    Stretch = 2,
}

fn mask_word(word: &str) -> String {
    if is_placeholder(word) {
        return word.to_string();
    }
    let Some(pats) = patterns() else {
        return VALUE_PLACEHOLDER.to_string();
    };
    let lead = pats
        .leading_punct
        .find(word)
        .map(|m| &word[m.start()..m.end()])
        .unwrap_or_default();
    let tail = pats
        .trailing_punct
        .find(word)
        .map(|m| &word[m.start()..m.end()])
        .unwrap_or_default();
    format!("{lead}{VALUE_PLACEHOLDER}{tail}")
}

/// Aligns templates of one file and line so any word or stretch that differs across records is
/// masked as `<value>` (`alignTelemetryLeakTemplates`).
pub fn align_telemetry_leak_templates(templates: &[String]) -> HashMap<String, String> {
    let mut distinct: Vec<&str> = Vec::new();
    for template in templates {
        if !template.is_empty() && !distinct.contains(&template.as_str()) {
            distinct.push(template.as_str());
        }
    }
    let words: Vec<Vec<&str>> = distinct.iter().map(|t| split_template_words(t)).collect();
    let mut masks: Vec<Vec<WordMask>> = words
        .iter()
        .map(|parts| vec![WordMask::Kept; parts.len()])
        .collect();

    for left in 0..words.len() {
        for right in (left + 1)..words.len() {
            let a = &words[left];
            let b = &words[right];
            if a.len() == b.len() {
                for index in 0..a.len() {
                    if a[index] != b[index] {
                        masks[left][index] = masks[left][index].max(WordMask::Word);
                        masks[right][index] = masks[right][index].max(WordMask::Word);
                    }
                }
                continue;
            }

            let mut prefix = 0usize;
            while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
                prefix += 1;
            }
            let mut suffix = 0usize;
            while suffix < a.len() - prefix
                && suffix < b.len() - prefix
                && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
            {
                suffix += 1;
            }
            for mask in masks[left].iter_mut().take(a.len() - suffix).skip(prefix) {
                *mask = WordMask::Stretch;
            }
            for mask in masks[right].iter_mut().take(b.len() - suffix).skip(prefix) {
                *mask = WordMask::Stretch;
            }
        }
    }

    let mut aligned = HashMap::with_capacity(distinct.len());
    for (index, &template) in distinct.iter().enumerate() {
        let parts = &words[index];
        let mask = &masks[index];
        if mask.iter().all(|&m| m == WordMask::Kept) {
            aligned.insert(template.to_string(), template.to_string());
            continue;
        }
        let mut kept: Vec<String> = Vec::new();
        for (at, &word) in parts.iter().enumerate() {
            if mask[at] == WordMask::Stretch {
                if at == 0 || mask[at - 1] != WordMask::Stretch {
                    kept.push(VALUE_PLACEHOLDER.to_string());
                }
                continue;
            }
            if mask[at] == WordMask::Word {
                kept.push(mask_word(word));
            } else {
                kept.push(word.to_string());
            }
        }
        aligned.insert(template.to_string(), kept.join(" "));
    }
    aligned
}

const OPENING_PUNCTUATION: &str = "\"'`«“‘([{";
const SENTENCE_BOUNDARIES: &str = ".!?:;=|)]}>";
const DASHES: &str = "-–—";

fn starts_sentence(gap: &str, is_first: bool) -> bool {
    if is_first {
        return true;
    }
    let chars: Vec<char> = gap.chars().collect();
    let mut at = chars.len();
    while at > 0 {
        let ch = chars[at - 1];
        if ch.is_whitespace() || OPENING_PUNCTUATION.contains(ch) {
            at -= 1;
        } else {
            break;
        }
    }
    if at == 0 {
        return false;
    }
    let last = chars[at - 1];
    if SENTENCE_BOUNDARIES.contains(last) {
        return true;
    }
    DASHES.contains(last) && at >= 2 && chars[at - 2].is_whitespace()
}

fn is_field_name(template: &str, start: usize, end: usize) -> bool {
    let bytes = template.as_bytes();
    if bytes.get(end) == Some(&b'=') {
        return true;
    }
    if start == 0 || bytes.get(start - 1) != Some(&b'"') || bytes.get(end) != Some(&b'"') {
        return false;
    }
    let mut after = end + 1;
    while bytes.get(after) == Some(&b' ') {
        after += 1;
    }
    bytes.get(after) == Some(&b':')
}

struct MaskedPiece {
    text: String,
    starts_with_value: bool,
    ends_with_value: bool,
}

fn mask_parts(parts: &[WordPart], joins_value_before: bool) -> MaskedPiece {
    let mut text = String::new();
    let mut ends_with_value = joins_value_before;
    for part in parts {
        if part.is_kept {
            text.push_str(&part.text);
            ends_with_value = false;
            continue;
        }
        if !ends_with_value {
            text.push_str(VALUE_PLACEHOLDER);
        }
        ends_with_value = true;
    }
    MaskedPiece {
        text,
        starts_with_value: parts.first().is_some_and(|p| !p.is_kept),
        ends_with_value,
    }
}

/// Masks every word in `template` that is not in the code vocabulary (`maskUnprovenWords`).
/// Returns `""` when nothing of the code's words remains.
pub fn mask_unproven_words(template: &str) -> String {
    if template.is_empty() {
        return String::new();
    }
    let Some(pats) = patterns() else {
        return String::new();
    };
    let mut masked = String::with_capacity(template.len());
    let mut copied_up_to = 0usize;
    let mut is_first = true;
    let mut ends_with_value = false;

    for m in pats.template_piece.find_iter(template) {
        let start = m.start();
        let end = m.end();
        let piece = &template[start..end];
        let gap = &template[copied_up_to..start];
        let place = WordPlace {
            at_sentence_start: starts_sentence(gap, is_first),
        };
        let is_word = !piece.starts_with('<');
        let mut keep = !is_word || is_field_name(template, start, end);
        let mut japanese_parts: Option<Vec<WordPart>> = None;

        if !keep && holds_japanese(piece) {
            let parts = japanese_word_parts(piece);
            keep = !parts.is_empty() && parts.iter().all(|part| part.is_kept);
            japanese_parts = Some(parts);
        } else if !keep {
            keep = is_code_word(piece, place);
        }

        is_first = false;
        copied_up_to = end;

        if keep {
            masked.push_str(gap);
            masked.push_str(piece);
            ends_with_value = piece == VALUE_PLACEHOLDER;
            continue;
        }

        let joins_value_before = ends_with_value && gap.trim().is_empty();

        if let Some(parts) = japanese_parts.as_deref() {
            if parts.iter().any(|part| part.is_kept) {
                let read = mask_parts(parts, joins_value_before);
                if !(read.starts_with_value && joins_value_before) {
                    masked.push_str(gap);
                }
                masked.push_str(&read.text);
                ends_with_value = read.ends_with_value;
                continue;
            }
        }

        if joins_value_before {
            continue;
        }

        masked.push_str(gap);
        masked.push_str(VALUE_PLACEHOLDER);
        ends_with_value = true;
    }

    masked.push_str(&template[copied_up_to..]);
    if has_code_word(&masked) {
        masked
    } else {
        String::new()
    }
}

/// Masks every part of a metric name that is not in the code vocabulary (`maskUnprovenNameParts`).
/// Returns `""` when nothing of the code's words remains.
pub fn mask_unproven_name_parts(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    let Some(pats) = patterns() else {
        return String::new();
    };
    let mut pieces: Vec<(&str, bool)> = Vec::new();
    let mut last = 0usize;
    for m in pats.name_separators.find_iter(name) {
        pieces.push((&name[last..m.start()], false));
        pieces.push((&name[m.start()..m.end()], true));
        last = m.end();
    }
    pieces.push((&name[last..], false));

    let mut kept: Vec<&str> = Vec::new();
    for (piece, is_sep) in pieces {
        if is_sep || piece.is_empty() {
            kept.push(piece);
            continue;
        }
        if is_code_word(
            piece,
            WordPlace {
                at_sentence_start: true,
            },
        ) {
            kept.push(piece);
            continue;
        }
        if kept.len() >= 2 && kept[kept.len() - 2] == VALUE_PLACEHOLDER {
            kept.pop();
            continue;
        }
        kept.push(VALUE_PLACEHOLDER);
    }

    let masked: String = kept.concat();
    if has_code_word(&masked) {
        masked
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_templates_and_masks_values_json_and_kv() {
        let name_of = |id: &str| match id {
            "email-address" => "Email address".to_string(),
            other => other.to_string(),
        };
        assert_eq!(
            build_telemetry_leak_template("User alice@example.com signed up", &[], &name_of),
            "User <Email address> signed up"
        );
        assert_eq!(
            build_telemetry_leak_template(
                r#"{"msg":"signup failed","email":"alice@example.com","count":42}"#,
                &[],
                &name_of
            ),
            r#"{"count":<value>,"email":"<Email address>","msg":"signup failed"}"#
        );
        assert_eq!(
            build_telemetry_leak_template(
                "msg=signup email=alice@example.com customer=acme",
                &[],
                &name_of
            ),
            "msg=signup email=<Email address> customer=<value>"
        );
    }

    #[test]
    fn aligns_templates_and_masks_unproven_words_and_metric_parts() {
        let templates = vec![
            "Payment declined for Ada".to_string(),
            "Payment declined for Grace".to_string(),
        ];
        let aligned = align_telemetry_leak_templates(&templates);
        assert_eq!(
            aligned.get("Payment declined for Ada").map(String::as_str),
            Some("Payment declined for <value>")
        );
        assert_eq!(
            mask_unproven_words("Payment declined for Ada Lovelace"),
            "Payment declined for <value>"
        );
        assert_eq!(
            mask_unproven_words("Ticket reassigned to jdoe"),
            "Ticket reassigned to <value>"
        );
        assert_eq!(
            mask_unproven_words("田中さんの注文が失敗しました"),
            "<value>の注文が失敗しました"
        );
        assert_eq!(
            mask_unproven_name_parts("logins.ada_lovelace.count"),
            "logins.<value>.count"
        );
        assert_eq!(
            mask_unproven_name_parts("acme_payments_total"),
            "<value>_payments_total"
        );
    }
}
