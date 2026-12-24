//! Monitor evidence redaction, credential stripping, and stored check preparation,
//! porting Node's `MonitorEvidenceRedaction.ts`, `MonitorPayloadRedaction.ts`,
//! and `MonitorRecordEvidence.ts`.
//!
//! Every rule scans in linear time (`O(n)`) with zero backtracking regexes:
//! - Sensitive field/header names (delegating credential names to `ou-log-redaction`
//!   plus whole-word secret/PII names and personal-data fragments);
//! - Credential/PII text rules (`ou_log_redaction::redact_log_string` + email addresses
//!   + Luhn-verified card numbers);
//! - Selective URL redaction (`redact_url`): keeps scheme, host, path, and safe query
//!   parameters while masking userinfo passwords and secret-looking query/fragment
//!   parameters (`api_key`, `token`, `sig`, `X-Amz-Signature`, `code`, etc.);
//! - Agent credential stripping (`strip_agent_credentials`) and stored check preparation
//!   (`to_stored_check`).

use crate::json::{js_number_text, object_id};
use crate::record_text::{Json, REQUEST_BODY_TEXT};
use crate::subscription_confirmation::{apply_fields_to_keep, get_fields_to_keep};
use ou_log_redaction::{is_sensitive_log_key, normalize_log_key, redact_log_string, REDACTED};
use percent_encoding::percent_decode_str;
use serde::de::IgnoredAny;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Replacement marker matching Node's `MonitorEvidenceRedaction.REDACTED`.
pub const EVIDENCE_REDACTED: &str = REDACTED;

/// Maximum recursive traversal depth (`MAX_DEPTH`).
const MAX_DEPTH: usize = 12;

/// Stands in for an existing `[REDACTED]` marker while text rules scan.
const MASKED_PLACEHOLDER: char = '\u{E000}';
const MASKED_PLACEHOLDER_STR: &str = "\u{E000}";

/// Maximum field name length inspected before defaulting to sensitive.
const MAX_CLASSIFIED_NAME_LENGTH: usize = 256;

/// The longest body whose fields are looked through by their names, in UTF-16 units as
/// JavaScript counts them (`MonitorEvaluationDetailsLimits.scannedBodyChars`).
const MAX_SCANNED_BODY_CHARS: usize = 2 * 1024 * 1024;

/// Whole words in a field/header name that mark its value as a credential or PII.
const SENSITIVE_NAME_WORDS: &[&str] = &[
    "key", "keys", "session", "sessions", "auth", "sig", "pin", "pwd", "pass", "cvv", "cvc", "ssn",
    "iban", "dob", "email", "emails", "phone", "phones", "mobile", "passport",
];

/// Multi-word personal data fragments checked against `normalize_log_key(name)`.
const PERSONAL_DATA_NAME_FRAGMENTS: &[&str] = &[
    "emailaddress",
    "phonenumber",
    "mobilenumber",
    "telephone",
    "dateofbirth",
    "birthdate",
    "birthday",
    "cardnumber",
    "creditcard",
    "debitcard",
    "securitycode",
    "socialsecurity",
    "taxid",
    "nationalid",
    "passportnumber",
];

/// Field names kept in responses even when numeric (`code` / `codes`).
const RESPONSE_CODE_NAMES: &[&str] = &["code", "codes"];

/// Query parameter names (normalized) carrying signatures/tokens/OAuth codes.
const SENSITIVE_QUERY_PARAMETER_NAMES: &[&str] = &[
    "sig",
    "code",
    "xamzsignature",
    "xamzcredential",
    "xamzsecuritytoken",
    "xgoogsignature",
    "xgoogcredential",
    "awsaccesskeyid",
];

/// Monitor types governed by `Monitor.keepResponseContent`.
const RESPONSE_CONTENT_MONITOR_TYPES: &[&str] = &["Website", "API", "Incoming Request"];

/// Header fields redacted/omitted in stored checks.
const HEADER_FIELDS: &[&str] = &["responseHeaders", "requestHeaders"];

/// Body fields redacted/omitted in stored checks.
const BODY_FIELDS: &[&str] = &["responseBody", "requestBody"];

/// Incoming email fields preserved verbatim until email evidence redaction lands.
const INCOMING_EMAIL_FIELDS: &[&str] = &[
    "emailFrom",
    "emailTo",
    "emailSubject",
    "emailBody",
    "emailBodyHtml",
    "emailHeaders",
    "attachments",
];

/// Splits an identifier into lowercase words: `X-API-Key` -> `["x", "api", "key"]`,
/// `sessionToken` -> `["session", "token"]`, `APIKey` -> `["api", "key"]`.
fn split_name_into_words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();

    for (index, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(current.to_ascii_lowercase());
                current.clear();
            }
            continue;
        }

        let prev = if index > 0 { chars[index - 1] } else { '\0' };
        let next = if index + 1 < chars.len() {
            chars[index + 1]
        } else {
            '\0'
        };

        let starts_word = !current.is_empty()
            && ch.is_ascii_uppercase()
            && (prev.is_ascii_lowercase() || prev.is_ascii_digit() || next.is_ascii_lowercase());
        if starts_word {
            words.push(current.to_ascii_lowercase());
            current.clear();
        }
        current.push(ch);
    }

    if !current.is_empty() {
        words.push(current.to_ascii_lowercase());
    }
    words
}

/// Whether a JSON field or header name holds a credential or personal data
/// (`MonitorEvidenceRedaction.isSensitiveName`).
pub fn is_sensitive_name(name: &str, value: Option<&Value>) -> bool {
    if name.is_empty() {
        return false;
    }
    if name.len() > MAX_CLASSIFIED_NAME_LENGTH {
        return true;
    }
    let normalized = normalize_log_key(name);
    if normalized.is_empty() {
        return false;
    }
    if !RESPONSE_CODE_NAMES.contains(&normalized.as_str()) && is_sensitive_log_key(name, value) {
        return true;
    }
    let words = split_name_into_words(name);
    if words
        .iter()
        .any(|word| SENSITIVE_NAME_WORDS.contains(&word.as_str()))
    {
        return true;
    }
    PERSONAL_DATA_NAME_FRAGMENTS
        .iter()
        .any(|fragment| normalized.contains(fragment))
}

/// Whether a header name is sensitive (`MonitorEvidenceRedaction.isSensitiveHeaderName`).
pub fn is_sensitive_header_name(name: &str) -> bool {
    is_sensitive_name(name, None)
}

/// Masks credentials, email addresses, and Luhn-valid card numbers in arbitrary text
/// (`MonitorEvidenceRedaction.redactText`). Idempotent on already-redacted text.
pub fn redact_text(text: &str) -> String {
    mask_text(text, |masked| {
        mask_card_numbers(&mask_email_addresses(&masked))
    })
}

/// Masks the credentials in a text and in the addresses in it, and leaves what is only personal,
/// such as an email address: what the audit log tells of a text. Idempotent on already-redacted
/// text.
pub fn redact_credentials(text: &str) -> String {
    let mask = |text: &str| mask_text(text, |masked| masked);
    redact_urls_in_text_with(&mask(text), |url| redact_url_with(url, mask))
}

/// Masks the credentials in `text`, then whatever else `mask_more` finds in what is left.
fn mask_text(text: &str, mask_more: impl FnOnce(String) -> String) -> String {
    if text.is_empty() {
        return String::new();
    }
    let has_masks = text.contains(REDACTED);
    let protected = if has_masks {
        text.replace(REDACTED, MASKED_PLACEHOLDER_STR)
    } else {
        text.to_string()
    };

    let after_log = redact_log_string(&protected);
    let closed = close_markers_once(&protected, &after_log);
    let masked = mask_more(closed);

    if masked.contains(MASKED_PLACEHOLDER) {
        masked.replace(MASKED_PLACEHOLDER_STR, REDACTED)
    } else {
        masked
    }
}

fn count_bracket_balance(text: &str) -> i64 {
    let mut balance: i64 = 0;
    for b in text.bytes() {
        match b {
            b']' => balance += 1,
            b'[' => balance -= 1,
            _ => {}
        }
    }
    balance
}

fn close_markers_once(before: &str, after: &str) -> String {
    let extra = count_bracket_balance(after) - count_bracket_balance(before);
    if extra <= 0 {
        return after.to_string();
    }
    let doubled = format!("{REDACTED}]");
    let mut result = String::with_capacity(after.len());
    let mut cursor = 0;
    let mut left = extra;
    while left > 0 {
        let Some(rel) = after[cursor..].find(&doubled) else {
            break;
        };
        let index = cursor + rel;
        result.push_str(&after[cursor..index]);
        result.push_str(REDACTED);
        cursor = index + doubled.len();
        left -= 1;
    }
    result.push_str(&after[cursor..]);
    result
}

/// Redacts a parsed JSON value recursively (`MonitorEvidenceRedaction.redactJson`).
pub fn redact_json(value: &Value) -> Value {
    redact_json_depth(value, 0)
}

fn redact_json_depth(value: &Value, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => Value::String(redact_urls_in_text(&redact_text(s))),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_json_depth(item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (key, child) in map {
                if is_sensitive_name(key, Some(child)) {
                    out.insert(key.clone(), Value::String(REDACTED.to_string()));
                } else {
                    out.insert(key.clone(), redact_json_depth(child, depth + 1));
                }
            }
            Value::Object(out)
        }
    }
}

/// [`redact_json`] of the beginning of `value`: as much of it as a text of `characters` can show.
pub fn redact_beginning(value: &Json, characters: usize) -> Json {
    redact_beginning_depth(value, 0, &mut characters.saturating_add(1))
}

/// `left` is how many characters are still missing. Every value has one at least, so what comes
/// after the last of them is not read.
fn redact_beginning_depth(value: &Json, depth: usize, left: &mut usize) -> Json {
    *left = left.saturating_sub(1);
    if depth > MAX_DEPTH {
        return Json::Null;
    }
    match value {
        Json::Array(items) => {
            let mut shown = Vec::new();
            for item in items {
                if *left == 0 {
                    break;
                }
                shown.push(redact_beginning_depth(item, depth + 1, left));
            }
            Json::Array(shown)
        }
        Json::Object(entries) => {
            let mut shown = Vec::new();
            for (key, child) in entries {
                if *left == 0 {
                    break;
                }
                let child = if is_sensitive_name(key, Some(&scalar(child))) {
                    *left -= 1;
                    Json::String(REDACTED.to_string())
                } else {
                    redact_beginning_depth(child, depth + 1, left)
                };
                shown.push((key.clone(), child));
            }
            Json::Object(shown)
        }
        Json::String(text) => Json::String(redact_urls_in_text(&redact_text(text))),
        Json::Null | Json::Bool(_) | Json::Number(_) => value.clone(),
    }
}

/// `value` as a name is judged with it: what a list or an object holds does not matter.
fn scalar(value: &Json) -> Value {
    match value {
        Json::Bool(flag) => Value::Bool(*flag),
        Json::Number(number) => Value::from(*number),
        Json::String(text) => Value::String(text.clone()),
        Json::Null | Json::Array(_) | Json::Object(_) => Value::Null,
    }
}

/// Redacts an HTTP header map (`MonitorEvidenceRedaction.redactHeaders`).
pub fn redact_headers(headers: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::with_capacity(headers.len());
    for (name, value) in headers {
        if is_sensitive_header_name(name) {
            out.insert(name.clone(), Value::String(REDACTED.to_string()));
        } else if let Some(s) = value.as_str() {
            out.insert(
                name.clone(),
                Value::String(redact_urls_in_text(&redact_text(s))),
            );
        } else {
            out.insert(name.clone(), redact_json_depth(value, 1));
        }
    }
    out
}

/// Masks userinfo passwords and secret-looking query/fragment parameters in a URL
/// without re-encoding placeholders (`MonitorEvidenceRedaction.redactUrl`).
pub fn redact_url(url: &str) -> String {
    redact_url_with(url, redact_text)
}

/// [`redact_url`], with `redact_part` for the text of its path, its query and its fragment.
fn redact_url_with(url: &str, redact_part: impl Fn(&str) -> String) -> String {
    if url.is_empty() {
        return String::new();
    }

    // Split structurally first so authority `user@host` is never mistaken for an
    // email address and `#fragment` is never swallowed by a query value regex.
    let (prefix_and_authority, rest_after_authority) = if let Some(scheme_end) = url.find("://") {
        let authority_start = scheme_end + 3;
        let after_scheme = &url[authority_start..];
        let authority_len = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_len];
        let masked_authority = match authority.rfind('@') {
            Some(at_sign) => {
                let user_info = &authority[..at_sign];
                let masked_user_info = match user_info.find(':') {
                    Some(colon) => format!("{}:{REDACTED}", &user_info[..colon]),
                    None => REDACTED.to_string(),
                };
                format!("{masked_user_info}{}", &authority[at_sign..])
            }
            None => authority.to_string(),
        };
        (
            format!("{}{masked_authority}", &url[..authority_start]),
            &after_scheme[authority_len..],
        )
    } else {
        (String::new(), url)
    };

    let (before_hash, fragment_opt) = match rest_after_authority.find('#') {
        Some(pos) => (
            &rest_after_authority[..pos],
            Some(&rest_after_authority[pos + 1..]),
        ),
        None => (rest_after_authority, None),
    };

    let (path, query_opt) = match before_hash.find('?') {
        Some(pos) => (&before_hash[..pos], Some(&before_hash[pos + 1..])),
        None => (before_hash, None),
    };

    let mut out = String::with_capacity(url.len());
    out.push_str(&prefix_and_authority);
    out.push_str(&redact_part(path));

    if let Some(query) = query_opt {
        out.push('?');
        let masked_query = mask_key_value_pairs(query);
        out.push_str(&redact_part(&masked_query));
    }

    if let Some(fragment) = fragment_opt {
        out.push('#');
        let masked_fragment = if fragment.contains('=') {
            mask_key_value_pairs(fragment)
        } else {
            fragment.to_string()
        };
        out.push_str(&redact_part(&masked_fragment));
    }

    out
}

fn mask_key_value_pairs(segment: &str) -> String {
    segment
        .split('&')
        .map(|pair| match pair.find('=') {
            None => pair.to_string(),
            Some(eq) => {
                let raw_name = &pair[..eq];
                if is_sensitive_query_parameter(raw_name) {
                    format!("{raw_name}={REDACTED}")
                } else {
                    pair.to_string()
                }
            }
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn is_sensitive_query_parameter(raw_name: &str) -> bool {
    let plus_as_space = raw_name.replace('+', " ");
    let decoded = percent_decode_str(&plus_as_space)
        .decode_utf8()
        .map(|cow| cow.into_owned())
        .unwrap_or_else(|_| raw_name.to_string());
    let normalized = normalize_log_key(&decoded);
    if SENSITIVE_QUERY_PARAMETER_NAMES.contains(&normalized.as_str()) {
        return true;
    }
    is_sensitive_name(&decoded, None)
}

/// Redacts every URL inside arbitrary text (`MonitorEvidenceRedaction.redactUrlsInText`).
pub fn redact_urls_in_text(input: &str) -> String {
    redact_urls_in_text_with(input, redact_url)
}

/// [`redact_urls_in_text`], with `redact` for each URL.
fn redact_urls_in_text_with(input: &str, redact: impl Fn(&str) -> String) -> String {
    if !input.contains("://") {
        return input.to_string();
    }
    let has_masks = input.contains(REDACTED);
    let text = if has_masks {
        input.replace(REDACTED, MASKED_PLACEHOLDER_STR)
    } else {
        input.to_string()
    };

    let bytes = text.as_bytes();
    let mut result = String::with_capacity(text.len());
    let mut cursor = 0;

    while let Some(rel) = text[cursor..].find("://") {
        let scheme_end = cursor + rel;
        let mut start = scheme_end;
        while start > cursor && scheme_end - start < 32 && is_scheme_byte(bytes[start - 1]) {
            start -= 1;
        }
        if start == scheme_end {
            result.push_str(&text[cursor..scheme_end + 3]);
            cursor = scheme_end + 3;
            continue;
        }
        let mut end = scheme_end + 3;
        while end < bytes.len() && !ends_url_byte(bytes[end]) {
            end += 1;
        }
        result.push_str(&text[cursor..start]);
        result.push_str(&redact(&text[start..end]));
        cursor = end;
    }

    result.push_str(&text[cursor..]);
    if result.contains(MASKED_PLACEHOLDER) {
        result.replace(MASKED_PLACEHOLDER_STR, REDACTED)
    } else {
        result
    }
}

fn is_scheme_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')
}

fn ends_url_byte(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b'<' | b'>' | b'`' | b')' | b']' | b'}'
    )
}

/// Masks every email address in text (`MonitorEvidenceRedaction.maskEmailAddresses`).
pub fn mask_email_addresses(text: &str) -> String {
    if !text.contains('@') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut result = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut search_from = 0;

    while let Some(rel) = text[search_from..].find('@') {
        let at = search_from + rel;
        let mut start = at;
        while start > cursor && at - start < 64 && is_local_part_byte(bytes[start - 1]) {
            start -= 1;
        }
        while start < at && bytes[start] == b'.' {
            start += 1;
        }

        let mut end = at + 1;
        while end < bytes.len() && end - at - 1 < 253 && is_domain_byte(bytes[end]) {
            end += 1;
        }
        while end > at + 1 && matches!(bytes[end - 1], b'.' | b'-') {
            end -= 1;
        }

        if start < at && is_email_domain(&text[at + 1..end]) {
            result.push_str(&text[cursor..start]);
            result.push_str(REDACTED);
            cursor = end;
            search_from = end;
        } else {
            search_from = at + 1;
        }
    }

    result.push_str(&text[cursor..]);
    result
}

fn is_local_part_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'%' | b'+' | b'-')
}

fn is_domain_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
}

fn is_email_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    if labels
        .iter()
        .any(|label| label.is_empty() || label.len() > 63)
    {
        return false;
    }
    let Some(tld) = labels.last() else {
        return false;
    };
    tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Masks every Luhn-valid payment card number in text
/// (`MonitorEvidenceRedaction.maskCardNumbers`).
pub fn mask_card_numbers(text: &str) -> String {
    if text.len() < 13 {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut result = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut index = 0;

    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() || (index > 0 && is_word_byte(bytes[index - 1])) {
            index += 1;
            continue;
        }

        let mut end = index;
        let mut digits = String::new();
        while end < bytes.len() {
            let current = bytes[end];
            if current.is_ascii_digit() {
                digits.push(current as char);
                end += 1;
                if digits.len() > 19 {
                    break;
                }
                continue;
            }
            if matches!(current, b' ' | b'-')
                && end + 1 < bytes.len()
                && bytes[end + 1].is_ascii_digit()
                && bytes[end - 1].is_ascii_digit()
            {
                end += 1;
                continue;
            }
            break;
        }

        let is_whole = digits.len() <= 19 && !(end < bytes.len() && is_word_byte(bytes[end]));
        if is_whole && is_card_number(&digits) {
            result.push_str(&text[cursor..index]);
            result.push_str(REDACTED);
            cursor = end;
        }

        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        index = end.max(index + 1);
    }

    result.push_str(&text[cursor..]);
    result
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Checks card network prefix, issued length, and Luhn checksum
/// (`MonitorEvidenceRedaction.isCardNumber`).
pub fn is_card_number(digits: &str) -> bool {
    let len = digits.len();
    if !(13..=19).contains(&len) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let p2 = digits[..2].parse::<u32>().unwrap_or(0);
    let p3 = digits[..3].parse::<u32>().unwrap_or(0);
    let p4 = digits[..4].parse::<u32>().unwrap_or(0);

    let has_network_prefix = (digits.starts_with('4') && matches!(len, 13 | 16 | 19))
        || (len == 16 && ((51..=55).contains(&p2) || (2221..=2720).contains(&p4)))
        || (len == 15 && matches!(p2, 34 | 37))
        || (len == 14 && ((300..=305).contains(&p3) || matches!(p2, 36 | 38)))
        || (len >= 16 && (p4 == 6011 || p2 == 65 || (644..=649).contains(&p3)))
        || (len >= 16 && (3528..=3589).contains(&p4))
        || (len >= 16 && p2 == 62)
        || p2 == 50
        || (56..=69).contains(&p2);

    if !has_network_prefix {
        return false;
    }

    let mut sum = 0u32;
    let mut should_double = false;
    for b in digits.bytes().rev() {
        let mut digit = u32::from(b - b'0');
        if should_double {
            digit *= 2;
            if digit > 9 {
                digit -= 9;
            }
        }
        sum += digit;
        should_double = !should_double;
    }
    sum.is_multiple_of(10)
}

/// A JSON text - an API monitor's response, a script's result - with the values of the fields
/// named as credentials or personal data masked where they stand, and the rest of it as it was
/// written (`MonitorEvidenceRedaction.maskSensitiveJsonTextValues`). A text that is not one whole
/// JSON object or array is returned as it is, for the text rules alone.
fn mask_sensitive_json_text_values(text: &str) -> String {
    let is_too_long =
        text.len() > MAX_SCANNED_BODY_CHARS && text.encode_utf16().count() > MAX_SCANNED_BODY_CHARS;
    let is_json = text.trim_start().starts_with(['{', '['])
        && !is_too_long
        && serde_json::from_str::<IgnoredAny>(text).is_ok();
    if !is_json {
        return text.to_string();
    }

    let bytes = text.as_bytes();
    let mut masked = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'"' {
            at += 1;
            continue;
        }
        let name_end = json_string_end(bytes, at);
        let colon = skip_json_whitespace(bytes, name_end);
        if bytes.get(colon) != Some(&b':') {
            // A text among the values: only a field's name has a colon behind it.
            at = name_end;
            continue;
        }
        let value = skip_json_whitespace(bytes, colon + 1);
        let is_container = matches!(bytes.get(value), Some(b'{' | b'['));
        let name = serde_json::from_str::<String>(&text[at..name_end])
            .unwrap_or_else(|_| text[at..name_end].to_string());
        // What an object or a list holds says nothing about its name, and is long to read.
        let held = (!is_container)
            .then(|| serde_json::from_str(&text[value..json_value_end(bytes, value)]).ok())
            .flatten();
        at = value;
        if is_sensitive_name(&name, held.as_ref()) {
            masked.push_str(&text[copied..value]);
            masked.push_str("\"[REDACTED]\"");
            at = json_value_end(bytes, value);
            copied = at;
        }
    }
    masked.push_str(&text[copied..]);
    masked
}

/// Where the string of a valid JSON text that begins at `start` ends, its quote included.
fn json_string_end(bytes: &[u8], start: usize) -> usize {
    let mut at = start + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    bytes.len()
}

/// Where the value of a valid JSON text that begins at `start` ends.
fn json_value_end(bytes: &[u8], start: usize) -> usize {
    let mut open = 0usize;
    let mut at = start;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => at = json_string_end(bytes, at),
            b'{' | b'[' => {
                open += 1;
                at += 1;
                continue;
            }
            b'}' | b']' => {
                open = open.saturating_sub(1);
                at += 1;
            }
            _ if open > 0 => {
                at += 1;
                continue;
            }
            _ => {
                let ends = |byte: &u8| matches!(byte, b',' | b'}' | b']') || is_json_space(*byte);
                let length = bytes[at..].iter().position(ends);
                at = length.map_or(bytes.len(), |length| at + length);
            }
        }
        if open == 0 {
            return at;
        }
    }
    bytes.len()
}

fn skip_json_whitespace(bytes: &[u8], start: usize) -> usize {
    let is_text = |byte: &u8| !is_json_space(*byte);
    let length = bytes
        .get(start..)
        .and_then(|rest| rest.iter().position(is_text));
    length.map_or(bytes.len(), |length| start + length)
}

fn is_json_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

/// Deletes every key classified as a credential by `is_sensitive_log_key`
/// (`MonitorPayloadRedaction.stripAgentCredentials`), returning a new value without
/// mutating the input. Used at the Server monitor ingest boundary so `secretKey`
/// never enters storage or evaluation state.
pub fn strip_agent_credentials(value: &Value) -> Value {
    walk_payload_redaction(value, true, 0)
}

/// Masks every key classified as a credential by `is_sensitive_log_key` with `[REDACTED]`
/// (`MonitorPayloadRedaction.redactForPersistence`).
pub fn redact_for_persistence(value: &Value) -> Value {
    walk_payload_redaction(value, false, 0)
}

fn walk_payload_redaction(value: &Value, drop_keys: bool, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| walk_payload_redaction(item, drop_keys, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            if is_typed_value(map) {
                return value.clone();
            }
            let mut out = Map::with_capacity(map.len());
            for (key, child) in map {
                if is_sensitive_log_key(key, Some(child)) {
                    if !drop_keys {
                        out.insert(key.clone(), Value::String(REDACTED.to_string()));
                    }
                    continue;
                }
                out.insert(
                    key.clone(),
                    walk_payload_redaction(child, drop_keys, depth + 1),
                );
            }
            Value::Object(out)
        }
    }
}

/// Whether an object is a value of one of OneUptime's types, as `JSONFunctions.serialize` writes it.
pub fn is_typed_value(map: &Map<String, Value>) -> bool {
    map.get("_type").and_then(Value::as_str).is_some() && map.contains_key("value")
}

/// Replaces literal secret values (longest first, >= 4 chars) anywhere in a JSON tree
/// with `[REDACTED]` (`MonitorSecretValueRedaction`).
pub fn hide_secret_values(value: &Value, secret_values: &[String]) -> Value {
    let mut needles: Vec<&str> = secret_values
        .iter()
        .map(String::as_str)
        .filter(|s| s.len() >= 4)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if needles.is_empty() {
        return value.clone();
    }
    // Longest first so overlapping secrets don't leave partial fragments.
    needles.sort_by_key(|s| std::cmp::Reverse(s.len()));
    hide_secret_values_depth(value, &needles, 0)
}

fn hide_secret_values_depth(value: &Value, needles: &[&str], depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => {
            let mut out = s.clone();
            for needle in needles {
                if out.contains(needle) {
                    out = out.replace(needle, REDACTED);
                }
            }
            Value::String(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| hide_secret_values_depth(item, needles, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), hide_secret_values_depth(v, needles, depth + 1));
            }
            Value::Object(out)
        }
    }
}

/// What is normal for the values of a check, which it carries to the criteria that judge by it:
/// for the queries of a metric check, also in each of its series; for a Logs or Traces check; for
/// an Exceptions check.
pub const METRIC_BASELINES: &str = "metricBaselines";
pub const COUNT_BASELINES: &str = "countBaselines";
pub const EXCEPTION_BASELINES: &str = "exceptionBaselines";

/// Takes what is normal out of a check that is to be kept.
fn remove_baselines(check: &mut Map<String, Value>) {
    for field in [METRIC_BASELINES, COUNT_BASELINES, EXCEPTION_BASELINES] {
        check.remove(field);
    }
    let series = check.get_mut("seriesBreakdown");
    for series in series.and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(series) = series.as_object_mut() {
            series.remove(METRIC_BASELINES);
        }
    }
}

/// Produces a redacted stored copy of a monitor check for `MonitorLogV4`,
/// `MonitorStatusTimeline.statusChangeLog`, and `Monitor.serverMonitorResponse`
/// (`MonitorRecordEvidence.toStoredCheck`).
///
/// Without a `monitor_type` it is a check a probe ran, and `keep_response_content` alone says
/// whether its content is kept. A run of a Synthetic Monitor whose screenshots are not kept says so
/// itself ([`without_screenshots`]).
pub fn to_stored_check(
    check: &Value,
    monitor_type: Option<&str>,
    configured_destination: Option<&str>,
    keep_response_content: bool,
    keep_screenshots: bool,
) -> Value {
    let bare = if keep_screenshots {
        None
    } else {
        without_screenshots(check)
    };
    let persisted = redact_for_persistence(bare.as_ref().unwrap_or(check));
    let Value::Object(mut fields) = persisted else {
        return redact_texts_only(&persisted, 0);
    };
    remove_baselines(&mut fields);

    // The body is stored once, where its secrets are masked.
    fields.remove(REQUEST_BODY_TEXT);

    let is_incoming_email = monitor_type == Some("Incoming Email");
    let governs_content =
        monitor_type.is_none_or(|mt| RESPONSE_CONTENT_MONITOR_TYPES.contains(&mt));
    let omit_content = governs_content && !keep_response_content;
    let mut omitted = bare.is_some() && !keep_response_content;
    let mut stored = Map::with_capacity(fields.len());

    for (field, value) in fields {
        let is_header = HEADER_FIELDS.contains(&field.as_str());
        if omit_content && (is_header || BODY_FIELDS.contains(&field.as_str())) {
            omitted = true;
            continue;
        }
        let redacted = match field.as_str() {
            _ if is_header => match &value {
                Value::Object(headers) => Value::Object(redact_headers(headers)),
                other => redact_texts_only(other, 1),
            },
            "requestBody" => {
                let redacted = redact_body(&value);
                match check.get("requestBody").map(get_fields_to_keep) {
                    Some(kept) if !kept.is_empty() => apply_fields_to_keep(&redacted, &kept),
                    _ => redacted,
                }
            }
            "responseBody" => redact_body(&value),
            "monitorDestination" => redact_check_destination(&value, configured_destination),
            "customCodeMonitorResponse" | "syntheticMonitorResponse" => match value {
                Value::Array(runs) => runs.into_iter().map(redact_script_run).collect(),
                run => redact_script_run(run),
            },
            email if is_incoming_email && INCOMING_EMAIL_FIELDS.contains(&email) => value,
            _ => redact_texts_only(&value, 1),
        };
        stored.insert(field, redacted);
    }

    if omitted {
        stored.insert("isResponseContentOmitted".to_string(), Value::Bool(true));
    }
    Value::Object(stored)
}

/// A body, or what a script returned: JSON - parsed, or still a text - loses the values of the
/// fields named as credentials or personal data, and every text in it is read by the text rules
/// (`MonitorRecordEvidence.redactBody`).
fn redact_body(body: &Value) -> Value {
    match body {
        Value::String(text) => {
            let masked = mask_sensitive_json_text_values(text);
            Value::String(redact_urls_in_text(&redact_text(&masked)))
        }
        parsed => redact_json(parsed),
    }
}

/// Where a check has the runs of a Synthetic Monitor.
const SYNTHETIC_RUNS: &str = "syntheticMonitorResponse";

/// The check without the screenshots of its runs, each of which says that it had some
/// (`StateChangeLogScreenshots.leaveOut`). `None` when none had any.
pub fn without_screenshots(check: &Value) -> Option<Value> {
    let fields = check.as_object()?;
    let has_any = |run: &Value| {
        let screenshots = run.get("screenshots").and_then(Value::as_object);
        screenshots.is_some_and(|screenshots| !screenshots.is_empty())
    };
    let bare = |run: &Value| match run {
        Value::Object(fields) if has_any(run) => {
            let others = fields.iter().filter(|(name, _)| *name != "screenshots");
            let mut run: Map<String, Value> = others
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            run.insert("areScreenshotsOmitted".to_string(), Value::Bool(true));
            Value::Object(run)
        }
        run => run.clone(),
    };
    let runs: Value = match fields.get(SYNTHETIC_RUNS)? {
        Value::Array(runs) if runs.iter().any(has_any) => runs.iter().map(bare).collect(),
        run if has_any(run) => bare(run),
        _ => return None,
    };
    let others = fields.iter().filter(|(name, _)| *name != SYNTHETIC_RUNS);
    let mut check: Map<String, Value> = others
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    check.insert(SYNTHETIC_RUNS.to_string(), runs);
    Some(Value::Object(check))
}

/// One run of a script (`MonitorRecordEvidence.redactScriptResponse`): its result read as a body
/// is, its screenshots kept as they are, the rest read as text.
fn redact_script_run(run: Value) -> Value {
    let Value::Object(fields) = run else {
        return redact_texts_only(&run, 1);
    };
    let mut redacted = Map::with_capacity(fields.len());
    for (field, value) in fields {
        let kept = match field.as_str() {
            "result" => redact_body(&value),
            "screenshots" => value,
            _ => redact_texts_only(&value, 2),
        };
        redacted.insert(field, kept);
    }
    Value::Object(redacted)
}

/// A probe's latest check of each step (`MonitorProbe.lastMonitoringLog`, keyed by step id) as
/// people read it (`MonitorRecordEvidence.redactLastChecks`): each as the monitor's logs would
/// keep it, with the destination `monitor_steps` has for its step.
pub fn redact_last_checks(
    last_checks: &Value,
    monitor_steps: &Value,
    keep_response_content: bool,
) -> Value {
    let redact = |check: &Value, destination: Option<&str>| {
        to_stored_check(
            check,
            None,
            destination,
            keep_response_content,
            keep_response_content,
        )
    };
    let Value::Object(checks) = last_checks else {
        return redact(last_checks, None);
    };
    checks
        .iter()
        .map(|(step_id, check)| {
            let step = find_check_step(monitor_steps, step_id);
            let destination = step.and_then(configured_destination_of_step);
            (step_id.clone(), redact(check, destination.as_deref()))
        })
        .collect()
}

/// The step of `monitor_steps` a check names (`MonitorRecordEvidence.findCheckStep`).
pub fn find_check_step<'a>(
    monitor_steps: &'a Value,
    step_id: &str,
) -> Option<&'a Map<String, Value>> {
    monitor_steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|step| step.get("value").and_then(Value::as_object))
        .find(|step| object_id(step.get("id")).as_deref() == Some(step_id))
}

/// Extracts the configured destination string (URL / Hostname / IP) on `step`
/// so stored check evidence preserves `{{monitorSecrets.*}}` templates instead
/// of leaking resolved destination secrets.
pub fn configured_destination_of_step(step: &Map<String, Value>) -> Option<String> {
    let dest = step.get("monitorDestination")?;
    match dest {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        _ => None,
    }
}

fn redact_check_destination(echoed: &Value, configured_destination: Option<&str>) -> Value {
    if let Some(configured) = configured_destination
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Value::String(if configured.contains("://") {
            redact_url(configured)
        } else {
            configured.to_string()
        });
    }
    let echoed_text = to_text(echoed);
    if !echoed_text.is_empty() && echoed_text.contains("://") {
        return Value::String(redact_url(&echoed_text));
    }
    redact_texts_only(echoed, 1)
}

fn redact_texts_only(value: &Value, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => Value::String(redact_urls_in_text(&redact_text(s))),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_texts_only(item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            if is_typed_value(map) {
                return value.clone();
            }
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), redact_texts_only(v, depth + 1));
            }
            Value::Object(out)
        }
    }
}

fn to_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n
            .as_f64()
            .filter(|f| f.is_finite())
            .map(js_number_text)
            .unwrap_or_default(),
        Value::Object(map) => {
            if map.contains_key("_type") {
                map.get("value")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_beginning_of_a_value_is_redacted_as_the_whole_is() {
        let deep = "[".repeat(40) + &"]".repeat(40);
        for body in [
            r#"{"b":[1,2.5,null,true,"x"],"a":{},"password":["p"],"mail":"ann@shop.example","z":[]}"#,
            r#"[{"token":"t"},{"code":123456},{"url":"https://u:p@shop.example/?key=k"},[],"",0]"#,
            r#""ann@shop.example""#,
            "7",
            &deep,
        ] {
            let value = Json::parse(body).unwrap_or(Json::Null);
            let whole = redact_beginning(&value, usize::MAX);
            let as_values = |json: &Json| serde_json::to_value(json).unwrap_or_default();
            assert_eq!(as_values(&whole), redact_json(&as_values(&value)), "{body}");
            let text = |json: &Json| serde_json::to_string(json).unwrap_or_default();
            let whole = text(&whole);
            for characters in 0..whole.len() + 2 {
                let beginning = text(&redact_beginning(&value, characters));
                assert!(
                    beginning == whole
                        || (beginning.len() > characters
                            && beginning.as_bytes()[..characters]
                                == whole.as_bytes()[..characters]),
                    "{characters} of {whole}: {beginning}"
                );
            }
        }
    }

    #[test]
    fn selective_url_redaction_keeps_safe_params_and_masks_secret_ones() {
        assert_eq!(
            redact_url("https://user:pw@example.com/v1/health?env=prod&api_key=abc123&page=2#section"),
            "https://user:[REDACTED]@example.com/v1/health?env=prod&api_key=[REDACTED]&page=2#section"
        );
        assert_eq!(
            redact_url("https://example.com/s3?X-Amz-Signature=deadbeef&X-Amz-Expires=300"),
            "https://example.com/s3?X-Amz-Signature=[REDACTED]&X-Amz-Expires=300"
        );
        assert_eq!(
            redact_url("https://token@example.com/cb?code=oauth123&state=ok#access_token=xyz&tab=1"),
            "https://[REDACTED]@example.com/cb?code=[REDACTED]&state=ok#access_token=[REDACTED]&tab=1"
        );
        assert_eq!(
            redact_url("https://example.com/api?token={{monitorSecrets.ApiKey}}&region=us"),
            "https://example.com/api?token=[REDACTED]&region=us"
        );
    }

    /// The audit log says what an address or a contact was changed to, and hides what signs in.
    #[test]
    fn credentials_are_masked_and_personal_data_stays() {
        for (text, told) in [
            (
                "Ask jane@example.com, or open https://jane:pw@example.com/u/jane@example.com?sig=ab1&page=2",
                "Ask jane@example.com, or open https://jane:[REDACTED]@example.com/u/jane@example.com?sig=[REDACTED]&page=2",
            ),
            (
                "Paid with 4111-1111-1111-1111, password=hunter2",
                "Paid with 4111-1111-1111-1111, password=[REDACTED]",
            ),
            ("Restart the API", "Restart the API"),
            ("", ""),
        ] {
            assert_eq!(redact_credentials(text), told);
            assert_eq!(redact_credentials(told), told, "again");
        }
    }

    #[test]
    fn sensitive_names_and_pii_masking_match_node() {
        assert!(is_sensitive_name("Authorization", None));
        assert!(is_sensitive_name("X-API-Key", None));
        assert!(is_sensitive_name("sessionToken", None));
        assert!(is_sensitive_name("user_email", None));
        assert!(is_sensitive_name("phoneNumber", None));
        assert!(!is_sensitive_name("monkey", None));
        assert!(!is_sensitive_name("keyboard", None));
        assert!(!is_sensitive_name("code", Some(&json!(503))));
        assert!(!is_sensitive_name("tokenCount", Some(&json!(120))));

        assert_eq!(
            redact_text("Contact alice.smith@example.com about order"),
            "Contact [REDACTED] about order"
        );
        // Valid Luhn Visa test card number.
        assert_eq!(
            redact_text("card 4111-1111-1111-1111 declined"),
            "card [REDACTED] declined"
        );
        // Non-card timestamp / ID should stay intact.
        assert_eq!(
            redact_text("timestamp 1700000000000 ok"),
            "timestamp 1700000000000 ok"
        );
    }

    #[test]
    fn strips_agent_credentials_without_mutating_input() {
        let raw = json!({
            "secretKey": "super-secret-agent-key",
            "hostname": "web-01",
            "basicInfrastructureMetrics": { "cpuMetrics": { "percentUsed": 42.0 } }
        });
        let stripped = strip_agent_credentials(&raw);
        assert!(stripped.get("secretKey").is_none());
        assert_eq!(stripped["hostname"], "web-01");
        assert_eq!(raw["secretKey"], "super-secret-agent-key");
    }

    #[test]
    fn a_run_says_that_its_screenshots_are_missing_and_the_check_only_that_it_keeps_no_content() {
        let check = json!({ "syntheticMonitorResponse": [{ "screenshots": { "home": "iVBOR" } }] });
        let runs = json!([{ "areScreenshotsOmitted": true }]);
        let stored = |keeps_content: bool| {
            to_stored_check(
                &check,
                Some("Synthetic Monitor"),
                None,
                keeps_content,
                false,
            )
        };
        assert_eq!(stored(true), json!({ "syntheticMonitorResponse": runs }));
        assert_eq!(
            stored(false),
            json!({ "syntheticMonitorResponse": runs, "isResponseContentOmitted": true })
        );
    }

    #[test]
    fn to_stored_check_respects_keep_response_content_and_redacts() {
        let check = json!({
            "monitorDestination": "https://api.example.com/v1?env=prod&api_key=leak",
            "responseHeaders": { "content-type": "application/json", "Authorization": "Bearer secret" },
            "responseBody": "{\"userEmail\":\"bob@example.com\",\"status\":\"ok\"}",
            "isOnline": true
        });
        let kept = to_stored_check(&check, Some("API"), None, true, true);
        assert_eq!(
            kept["monitorDestination"],
            "https://api.example.com/v1?env=prod&api_key=[REDACTED]"
        );
        assert_eq!(kept["responseHeaders"]["content-type"], "application/json");
        assert_eq!(kept["responseHeaders"]["Authorization"], "[REDACTED]");
        assert!(kept["responseBody"]
            .as_str()
            .is_some_and(|b| b.contains("[REDACTED]") && !b.contains("bob@example.com")));
        assert!(kept.get("isResponseContentOmitted").is_none());

        let omitted = to_stored_check(&check, Some("API"), None, false, false);
        assert!(omitted.get("responseBody").is_none());
        assert!(omitted.get("responseHeaders").is_none());
        assert_eq!(omitted["isResponseContentOmitted"], true);
    }

    #[test]
    fn a_json_text_loses_the_values_of_its_sensitive_fields_and_is_otherwise_as_written() {
        let text = r#" { "b" : 1.50, "a": {"Password" : "x\"}y", "list":[{"e\u006dail":"é"},"pin\": 1"]},
  "session":{"id":[1,"]"],"u":{}}, "auth":null,"code": 200, "z":"é", "sig": [ ] }"#;
        let masked = r#" { "b" : 1.50, "a": {"Password" : "[REDACTED]", "list":[{"e\u006dail":"[REDACTED]"},"pin\": 1"]},
  "session":"[REDACTED]", "auth":"[REDACTED]","code": 200, "z":"é", "sig": "[REDACTED]" }"#;
        assert_eq!(mask_sensitive_json_text_values(text), masked);
        assert_eq!(mask_sensitive_json_text_values(masked), masked);
        assert_eq!(
            mask_sensitive_json_text_values(r#"[{"pwd":-1e5},{"pwd":true}]"#),
            r#"[{"pwd":"[REDACTED]"},{"pwd":"[REDACTED]"}]"#
        );
        // Not one whole object or list: the text rules alone read it.
        for text in [
            "",
            "{",
            r#"{"pwd":"x""#,
            r#"{"pwd":"x"} {}"#,
            r#""pwd""#,
            "pwd=1",
        ] {
            assert_eq!(mask_sensitive_json_text_values(text), text);
        }
    }

    #[test]
    fn a_large_json_body_is_masked_too_up_to_what_node_reads() {
        let filler = "é".repeat(1024 * 1024);
        let body = format!(r#"{{"filler":"{filler}","mobile":"+1 555 0100"}}"#);
        assert!(mask_sensitive_json_text_values(&body).ends_with(r#","mobile":"[REDACTED]"}"#));
        let body = body.replace('é', "xx");
        assert!(mask_sensitive_json_text_values(&body).ends_with(r#""+1 555 0100"}"#));
    }

    #[test]
    fn last_checks_are_masked_step_by_step_with_the_destination_each_was_written_with() {
        let step = |id: Value, destination: Value| json!({"value": {"id": id, "monitorDestination": destination}});
        let steps = json!({"value": {"monitorStepsInstanceArray": [
            step(json!("one"), json!({"_type": "URL", "value": "https://{{monitorSecrets.H}}/?sig=1"})),
            step(json!({"_type": "ObjectID", "value": "two"}), json!("10.0.0.1")),
        ]}});
        let check = json!({
            "monitorDestination": {"_type": "URL", "value": "https://hidden.example.com/?sig=1"},
            "responseHeaders": {"Set-Cookie": "sid=1", "content-type": "text/html"},
            "responseBody": {"user": {"email": "jane@example.com", "plan": "free"}},
            "customCodeMonitorResponse": {
                "result": "{\"token\": \"t\"}", "logMessages": ["mail to jane@example.com"],
            },
            "syntheticMonitorResponse": {"screenshots": {"home": "iVBOR"}, "result": {"pin": 1}},
            "evaluationSummary": {"events": [{"message": "Bearer abc.def.ghi"}]},
        });
        let last = json!({"one": check, "two": check, "gone": check, "text": "jane@example.com"});

        let seen = redact_last_checks(&last, &steps, true);
        let destinations =
            ["one", "two", "gone"].map(|step| seen[step]["monitorDestination"].clone());
        assert_eq!(
            destinations,
            [
                json!("https://{{monitorSecrets.H}}/?sig=[REDACTED]"),
                json!("10.0.0.1"),
                json!("https://hidden.example.com/?sig=[REDACTED]"),
            ]
        );
        assert_eq!(seen["text"], "[REDACTED]");
        let one = &seen["one"];
        assert_eq!(
            one["responseHeaders"],
            json!({"Set-Cookie": "[REDACTED]", "content-type": "text/html"})
        );
        let user = json!({"user": {"email": "[REDACTED]", "plan": "free"}});
        assert_eq!(one["responseBody"], user);
        assert_eq!(
            one["customCodeMonitorResponse"],
            json!({"result": "{\"token\": \"[REDACTED]\"}", "logMessages": ["mail to [REDACTED]"]})
        );
        assert_eq!(
            one["syntheticMonitorResponse"],
            json!({"screenshots": {"home": "iVBOR"}, "result": {"pin": "[REDACTED]"}})
        );
        assert_eq!(
            one["evaluationSummary"],
            json!({"events": [{"message": "Bearer [REDACTED]"}]})
        );
        assert_eq!(one.get("isResponseContentOmitted"), None);

        let seen = redact_last_checks(&last, &Value::Null, false);
        for left_out in ["responseHeaders", "responseBody"] {
            assert_eq!(seen["one"].get(left_out), None);
        }
        assert_eq!(seen["one"]["isResponseContentOmitted"], true);
        assert_eq!(redact_last_checks(&json!({}), &steps, true), json!({}));
    }

    #[test]
    fn close_markers_depth_limit_urls_and_value_coercion_cover_edge_branches() {
        assert_eq!(close_markers_once("a", "x[REDACTED]]y"), "x[REDACTED]y");
        assert_eq!(close_markers_once("a]", "x[REDACTED]]y"), "x[REDACTED]]y");
        assert_eq!(redact_json_depth(&json!("hi"), MAX_DEPTH + 1), Value::Null);
        let plain_url =
            redact_urls_in_text("visit https://example.com/path and http://u:p@host.io/x");
        assert!(plain_url.contains("https://example.com/path"));
        assert!(!plain_url.contains("u:p"));
        let hidden = hide_secret_values(
            &json!({
                "num": 987654,
                "typed": { "_type": "Secret", "value": "topsecret99" },
                "flag": true,
                "nested": [{ "a": "topsecret99" }]
            }),
            &["topsecret99".to_string()],
        );
        assert!(!hidden.to_string().contains("topsecret99"));
    }
}
