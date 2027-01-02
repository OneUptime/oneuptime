//! What a model is never shown of a tool result, a prompt or an answer: Node's
//! `ToolResultSerializer.redact` (packages/Common/Server/Utils/AI/Toolbox/Serializer.ts), its
//! rules in its order, each writing its own placeholder.
//!
//! Ported as Node has them: the JWT, Bearer token, private key, AWS access key, GitHub token,
//! Slack token, Google API key, hex and `password=...` rules (the last with more names than
//! Node's), each of which also reads the text with its percent-escapes read
//! (`PercentDecodedText`) and hides what it finds there as it is written; and the email, IP
//! address, card, phone number and Social Security number rules, which find what Data Security's
//! own detectors and readings find (`crate::redaction_readings`): email addresses in every script
//! and reading, IPv4 and IPv6 addresses as an IP Address scrub rule finds them, card numbers in
//! every script's digits and every reading, phone numbers and the spellings of a Social Security
//! number, a field's name hinting what its value holds.
//!
//! `redact` runs the rules alone, as Node's does. `redact_and_omit_embedded_data` - Node's
//! `redactAndOmitEmbeddedData`, which every caller that redacts text for a model goes through -
//! leaves the data embedded in the text out around them (`crate::prompt_text`): `data:` URLs
//! first, and long runs of base64 last.

use crate::code_task::present::{utf16_len, utf16_prefix};
use crate::llm::{is_js_white_space, skip_whitespace};
use crate::{prompt_text, redaction_readings};
use serde_json::{Map, Value};

/// Maximum rows serialized before a truncation marker is appended (`MAX_ROWS`).
pub const MAX_SERIALIZER_ROWS: usize = 50;
/// Maximum UTF-16 units per field before a truncation marker is appended (`MAX_FIELD_LENGTH`).
pub const MAX_SERIALIZER_FIELD_LENGTH: usize = 4_000;
/// Maximum UTF-8 bytes per serialized payload (`MAX_PAYLOAD_BYTES`).
pub const MAX_SERIALIZER_PAYLOAD_BYTES: usize = 64 * 1024;

/// Output of [`ToolResultSerializer::serialize_rows`] or [`ToolResultSerializer::serialize_text`]
/// (Node's `SerializedResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerializedResult {
    /// Formatted, redacted, and capped text for the model.
    pub text: String,
    /// Total row count before row capping.
    pub row_count: usize,
    /// Number of values hidden by redaction rules.
    pub redaction_count: usize,
    /// Whether row, field, or byte caps cut any part of the payload.
    pub is_truncated: bool,
    /// UTF-8 byte length of `text`.
    pub bytes: usize,
}

/// Options controlling what `ToolResultSerializer::redact` scrubs.
#[derive(Debug, Clone, Copy, Default)]
pub struct RedactionOptions {
    /// Node's `keepSecurityObservables`: email addresses, IP addresses, phone numbers and long hex
    /// digests (file hashes) are kept for security triage, while secrets, keys, cards and SSNs
    /// are still hidden.
    pub keep_security_observables: bool,
}

/// Outcome of redacting a string or payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionResult {
    /// Redacted text safe to place into prompts or logs.
    pub text: String,
    /// How many values the rules hid.
    pub redaction_count: usize,
}

/// Redacts secrets, PII and public IPs before tool outputs enter LLM prompts, with the data
/// embedded in them left out.
#[derive(Debug, Default)]
pub struct ToolResultSerializer;

impl ToolResultSerializer {
    /// Node's `redact` with default options: secrets and sensitive observables hidden.
    pub fn redact(text: &str) -> RedactionResult {
        Self::redact_with_options(text, RedactionOptions::default())
    }

    /// Node's `redact`: `text` by Node's rules, in their order; a value one rule hid is a
    /// placeholder the next reads. Embedded data is read as any other text.
    pub fn redact_with_options(text: &str, opts: RedactionOptions) -> RedactionResult {
        Self::redact_in_field(text, opts, None)
    }

    /// Node's `redact` of the value of the field `field` (`RedactionOptions.field`, a row's
    /// column): the field's name hints what its value holds - under `user.phone` a national
    /// number needs no word beside it to be one.
    pub fn redact_in_field(
        text: &str,
        opts: RedactionOptions,
        field: Option<&str>,
    ) -> RedactionResult {
        let mut current = text.to_string();
        let mut count = 0usize;
        for rule in RULES {
            if opts.keep_security_observables && rule.is_security_observable() {
                continue;
            }
            let (next, hidden) = rule.apply(&current, field);
            current = next;
            count += hidden;
        }
        RedactionResult {
            text: current,
            redaction_count: count,
        }
    }

    /// Node's `redactAndOmitEmbeddedData`: redaction, with the data embedded in the text left out
    /// around it (`PromptText`). `data:` URLs first, so a screenshot's megabytes of base64 never
    /// reach the rules, which read everything else exactly as it was; and any long run of base64
    /// last, because a secret glued to one would otherwise lose its first part, and with it the
    /// shape a rule knows it by. What was left out is no value hidden, and is not counted.
    pub fn redact_and_omit_embedded_data(text: &str, opts: RedactionOptions) -> RedactionResult {
        Self::redact_field_and_omit_embedded_data(text, opts, None)
    }

    /// [`Self::redact_and_omit_embedded_data`] of the value of the field `field`
    /// (`redactAndOmitEmbeddedData(value, { ...options, field })`, as a row's values are
    /// serialized).
    pub fn redact_field_and_omit_embedded_data(
        text: &str,
        opts: RedactionOptions,
        field: Option<&str>,
    ) -> RedactionResult {
        let redacted = Self::redact_in_field(&prompt_text::omit_data_urls(text).text, opts, field);
        RedactionResult {
            text: prompt_text::omit_encoded_runs(&redacted.text)
                .text
                .into_owned(),
            redaction_count: redacted.redaction_count,
        }
    }

    /// Every string inside a `serde_json::Value` through `redact_and_omit_embedded_data`, its shape
    /// and keys kept: the walk of Node's `redactStructuredOutputSecrets`.
    pub fn redact_json_value(value: &Value, opts: RedactionOptions) -> (Value, usize) {
        match value {
            Value::String(s) => {
                let res = Self::redact_and_omit_embedded_data(s, opts);
                (Value::String(res.text), res.redaction_count)
            }
            Value::Array(arr) => {
                let mut total = 0usize;
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    let (v, c) = Self::redact_json_value(item, opts);
                    total += c;
                    out.push(v);
                }
                (Value::Array(out), total)
            }
            Value::Object(map) => {
                let mut total = 0usize;
                let mut out = Map::new();
                for (k, v) in map {
                    let (nv, c) = Self::redact_json_value(v, opts);
                    total += c;
                    out.insert(k.clone(), nv);
                }
                (Value::Object(out), total)
            }
            other => (other.clone(), 0),
        }
    }

    /// Truncates `text` to at most `max_bytes` UTF-8 bytes on a character boundary
    /// (`truncateToBytes`).
    fn truncate_to_bytes(text: &str, max_bytes: usize) -> &str {
        if text.len() <= max_bytes {
            return text;
        }
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    }

    /// Truncates a field value at [`MAX_SERIALIZER_FIELD_LENGTH`] UTF-16 units (`truncateField`).
    fn truncate_field(value: &str) -> (String, bool) {
        if utf16_len(value) <= MAX_SERIALIZER_FIELD_LENGTH {
            return (value.to_string(), false);
        }
        (
            format!(
                "{}… [truncated]",
                utf16_prefix(value, MAX_SERIALIZER_FIELD_LENGTH)
            ),
            true,
        )
    }

    /// Formats one JSON value as Node's `serializeValue`.
    fn serialize_value(value: &Value) -> String {
        match value {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => number.to_string(),
            Value::Array(_) | Value::Object(_) => value.to_string(),
        }
    }

    /// Serializes ordered-field rows as a compact markdown-ish record list
    /// (`ToolResultSerializer.serializeRows`), applying row cap, per-field truncation, redaction
    /// with field hints, and total payload byte cap.
    pub fn serialize_rows(
        rows: &[Vec<(String, Value)>],
        total_row_count: Option<usize>,
        opts: RedactionOptions,
    ) -> SerializedResult {
        let mut is_truncated = false;
        let mut redaction_count = 0usize;

        let rows_to_serialize = if rows.len() > MAX_SERIALIZER_ROWS {
            is_truncated = true;
            &rows[..MAX_SERIALIZER_ROWS]
        } else {
            rows
        };

        let mut lines: Vec<String> = Vec::with_capacity(rows_to_serialize.len());
        for row in rows_to_serialize {
            let mut parts: Vec<String> = Vec::new();
            for (key, value) in row {
                let raw = Self::serialize_value(value);
                if raw.is_empty() {
                    continue;
                }
                let redacted =
                    Self::redact_field_and_omit_embedded_data(&raw, opts, Some(key.as_str()));
                redaction_count += redacted.redaction_count;
                let (truncated, was_cut) = Self::truncate_field(&redacted.text);
                if was_cut {
                    is_truncated = true;
                }
                parts.push(format!("{key}={truncated}"));
            }
            lines.push(format!("- {}", parts.join(" | ")));
        }

        let mut text = lines.join("\n");
        if text.len() > MAX_SERIALIZER_PAYLOAD_BYTES {
            is_truncated = true;
            while lines.len() > 1 && lines.join("\n").len() > MAX_SERIALIZER_PAYLOAD_BYTES {
                lines.pop();
            }
            let joined = lines.join("\n");
            text = format!(
                "{}\n… [payload truncated]",
                Self::truncate_to_bytes(&joined, MAX_SERIALIZER_PAYLOAD_BYTES)
            );
        }

        let row_count = total_row_count.unwrap_or(rows.len());
        if rows.is_empty() {
            text = "(no rows found)".to_string();
        }
        if rows.len() > MAX_SERIALIZER_ROWS {
            text = format!(
                "{text}\n… [showing the first {MAX_SERIALIZER_ROWS} of {row_count} rows; narrow the query — a shorter time range or more filters — to see the rest]"
            );
        }

        let bytes = text.len();
        SerializedResult {
            text,
            row_count,
            redaction_count,
            is_truncated,
            bytes,
        }
    }

    /// Serializes free-form text such as a rendered span tree (`ToolResultSerializer.serializeText`).
    pub fn serialize_text(text: &str, row_count: usize) -> SerializedResult {
        let redacted = Self::redact_and_omit_embedded_data(text, RedactionOptions::default());
        let mut output = redacted.text;
        let mut is_truncated = false;
        if output.len() > MAX_SERIALIZER_PAYLOAD_BYTES {
            output = format!(
                "{}… [payload truncated]",
                Self::truncate_to_bytes(&output, MAX_SERIALIZER_PAYLOAD_BYTES)
            );
            is_truncated = true;
        }
        if output.is_empty() {
            output = "(no data found)".to_string();
        }
        let bytes = output.len();
        SerializedResult {
            text: output,
            row_count,
            redaction_count: redacted.redaction_count,
            is_truncated,
            bytes,
        }
    }
}

// ----------------------------------------------------------------------------
// The rules
// ----------------------------------------------------------------------------

/// One of Node's `REDACTION_RULES`: a pattern and what replaces each match, or a rule that finds
/// the ranges it hides itself.
#[derive(Debug, Clone, Copy)]
enum Rule {
    Pattern(Pattern),
    Ranges(Ranges),
}

/// Node's `REDACTION_RULES`, in their order.
const RULES: [Rule; 14] = [
    Rule::Pattern(Pattern::Jwt),
    Rule::Pattern(Pattern::Bearer),
    Rule::Ranges(Ranges::PrivateKey),
    Rule::Pattern(Pattern::AwsAccessKeyId),
    Rule::Pattern(Pattern::GithubToken),
    Rule::Pattern(Pattern::SlackToken),
    Rule::Pattern(Pattern::GoogleApiKey),
    Rule::Ranges(Ranges::Email),
    Rule::Ranges(Ranges::IpAddress),
    Rule::Ranges(Ranges::CreditCard),
    Rule::Ranges(Ranges::PhoneNumber),
    Rule::Ranges(Ranges::UsSsn),
    Rule::Pattern(Pattern::HexSecret),
    Rule::Pattern(Pattern::KeyValueSecret),
];

/// The placeholders the rules write in place of what they hide, in their order
/// (`REDACTION_PLACEHOLDERS`).
pub fn redaction_placeholders() -> Vec<&'static str> {
    RULES.iter().map(|rule| rule.placeholder()).collect()
}

impl Rule {
    /// What it writes in place of what it hides.
    fn placeholder(self) -> &'static str {
        match self {
            Rule::Pattern(pattern) => pattern.placeholder(),
            Rule::Ranges(ranges) => ranges.placeholder(),
        }
    }

    /// Node's `SECURITY_OBSERVABLE_RULE_NAMES`.
    fn is_security_observable(self) -> bool {
        matches!(
            self,
            Rule::Ranges(Ranges::Email | Ranges::IpAddress | Ranges::PhoneNumber)
                | Rule::Pattern(Pattern::HexSecret)
        )
    }

    fn apply(self, text: &str, field: Option<&str>) -> (String, usize) {
        match self {
            Rule::Pattern(pattern) => pattern.apply(text),
            Rule::Ranges(ranges) => {
                replace_ranges(text, &ranges.find(text, field), ranges.placeholder())
            }
        }
    }
}

/// The rules Node writes as a pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pattern {
    Jwt,
    Bearer,
    AwsAccessKeyId,
    GithubToken,
    SlackToken,
    GoogleApiKey,
    HexSecret,
    KeyValueSecret,
}

/// A pattern's match: where it ends, and how much of its start the replacement keeps.
type PatternMatch = (usize, usize);

impl Pattern {
    fn placeholder(self) -> &'static str {
        match self {
            Pattern::Jwt => "[redacted-jwt]",
            Pattern::Bearer => "[redacted-token]",
            Pattern::AwsAccessKeyId => "[redacted-aws-key]",
            Pattern::GithubToken => "[redacted-github-token]",
            Pattern::SlackToken => "[redacted-slack-token]",
            Pattern::GoogleApiKey => "[redacted-google-api-key]",
            Pattern::HexSecret => "[redacted-hex]",
            Pattern::KeyValueSecret => "[redacted]",
        }
    }

    /// Node's `applyRedactionRule`: every match replaced, then what the text holds behind its
    /// percent-escapes (`redactWithEscapesRead`).
    fn apply(self, text: &str) -> (String, usize) {
        let mut out = String::with_capacity(text.len());
        let mut copied = 0usize;
        let found = self.matches(text);
        for &(start, end, kept) in &found {
            out.push_str(&text[copied..start]);
            out.push_str(&self.replacement(&text[start..end], kept));
            copied = end;
        }
        out.push_str(&text[copied..]);
        let (out, escaped) = self.redact_with_escapes_read(out);
        (out, found.len() + escaped)
    }

    /// The match's replacement: the part of its start the rule keeps (`$1`, `$1$2`), then the
    /// placeholder; a Bearer token's is always `Bearer [redacted-token]`.
    fn replacement(self, matched: &str, kept: usize) -> String {
        match self {
            Pattern::Bearer => "Bearer [redacted-token]".to_string(),
            _ => format!("{}{}", &matched[..kept], self.placeholder()),
        }
    }

    /// A secret in a percent-encoded URL, hidden as it is written (#11031): the pattern read in
    /// the text with its escapes read, and each value found there hidden on the characters it
    /// is written with, past what the replacement keeps. What the text as written already hid
    /// is a placeholder, never hidden again.
    fn redact_with_escapes_read(self, text: String) -> (String, usize) {
        let Some(read) = PercentDecodedText::read(&text) else {
            return (text, 0);
        };
        let ranges: Vec<(usize, usize)> = self
            .matches(&read.readable)
            .into_iter()
            .map(|(start, end, kept)| (start + kept, end))
            .filter(|&(start, end)| end > start && &read.readable[start..end] != self.placeholder())
            .map(|(start, end)| (read.to_written(start), read.to_written(end)))
            .collect();
        replace_ranges(&text, &merge_ranges(ranges), self.placeholder())
    }

    /// Every match, left to right, as JavaScript's global `replace` and `matchAll` find them:
    /// where each starts and ends, and how much of its start its replacement keeps.
    fn matches(self, text: &str) -> Vec<(usize, usize, usize)> {
        let bytes = text.as_bytes();
        let mut found = Vec::new();
        let mut at = 0usize;
        while at < bytes.len() {
            match self.match_at(text, at) {
                Some((end, kept)) => {
                    found.push((at, end, kept));
                    at = end;
                }
                // Each pattern begins with an ASCII character: no match starts inside a
                // character of more bytes than one.
                None => at += 1,
            }
        }
        found
    }

    fn match_at(self, text: &str, at: usize) -> Option<PatternMatch> {
        let bytes = text.as_bytes();
        match self {
            Pattern::Jwt => jwt_at(bytes, at),
            Pattern::Bearer => bearer_at(text, at),
            Pattern::AwsAccessKeyId => aws_access_key_id_at(bytes, at).map(|end| (end, 0)),
            Pattern::GithubToken => github_token_at(bytes, at).map(|end| (end, 0)),
            Pattern::SlackToken => slack_token_at(bytes, at).map(|end| (end, 0)),
            Pattern::GoogleApiKey => google_api_key_at(bytes, at).map(|end| (end, 0)),
            Pattern::HexSecret => hex_secret_at(bytes, at).map(|end| (end, 0)),
            Pattern::KeyValueSecret => key_value_secret_at(text, at),
        }
    }
}

/// JavaScript's `\w` without the `u` flag: what `\b` tells apart.
fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_word_before(bytes: &[u8], at: usize) -> bool {
    at > 0 && is_word(bytes[at - 1])
}

fn is_word_at(bytes: &[u8], at: usize) -> bool {
    bytes.get(at).is_some_and(|&byte| is_word(byte))
}

/// JavaScript's `\b` at `at`.
fn is_word_edge(bytes: &[u8], at: usize) -> bool {
    is_word_before(bytes, at) != is_word_at(bytes, at)
}

/// How many bytes from `from` on are `wanted`.
fn run_of(bytes: &[u8], from: usize, wanted: impl Fn(u8) -> bool) -> usize {
    bytes.get(from..).map_or(0, |rest| {
        rest.iter().take_while(|&&byte| wanted(byte)).count()
    })
}

fn is_token_character(byte: u8) -> bool {
    is_word(byte) || byte == b'-'
}

/// `(?<![A-Za-z0-9_-])(?=([A-Za-z0-9_-]*?)eyJ)\1eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{5,}`:
/// looked for once per run of a token's characters, from the run's first `eyJ` (the
/// look-ahead settles there), keeping the run before it.
fn jwt_at(bytes: &[u8], at: usize) -> Option<PatternMatch> {
    if at > 0 && is_token_character(bytes[at - 1]) {
        return None;
    }
    let run = run_of(bytes, at, is_token_character);
    let kept = bytes[at..at + run]
        .windows(3)
        .position(|three| three == b"eyJ")?;
    // The first segment runs to the run's end.
    let first_dot = at + run;
    if run - kept - 3 < 10 || bytes.get(first_dot) != Some(&b'.') {
        return None;
    }
    let second = run_of(bytes, first_dot + 1, is_token_character);
    let second_dot = first_dot + 1 + second;
    if second < 10 || bytes.get(second_dot) != Some(&b'.') {
        return None;
    }
    let third = run_of(bytes, second_dot + 1, is_token_character);
    (third >= 5).then_some((second_dot + 1 + third, kept))
}

/// `/Bearer\s+[A-Za-z0-9._~+/-]{16,}=*/i`, keeping `Bearer` and its spaces.
fn bearer_at(text: &str, at: usize) -> Option<PatternMatch> {
    let bytes = text.as_bytes();
    if !bytes.get(at..at + 6)?.eq_ignore_ascii_case(b"Bearer") {
        return None;
    }
    let token_start = skip_whitespace(text, at + 6);
    if token_start == at + 6 {
        return None;
    }
    let token = run_of(bytes, token_start, |byte| {
        byte.is_ascii_alphanumeric() || b"._~+/-".contains(&byte)
    });
    if token < 16 {
        return None;
    }
    let end = token_start + token;
    Some((
        end + run_of(bytes, end, |byte| byte == b'='),
        token_start - at,
    ))
}

/// `\b(?:AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}\b`.
fn aws_access_key_id_at(bytes: &[u8], at: usize) -> Option<usize> {
    const PREFIXES: [&[u8]; 9] = [
        b"AKIA", b"ASIA", b"AGPA", b"AIDA", b"AROA", b"AIPA", b"ANPA", b"ANVA", b"ASCA",
    ];
    let end = at + 20;
    let is_key = !is_word_before(bytes, at)
        && PREFIXES
            .iter()
            .any(|prefix| bytes[at..].starts_with(prefix))
        && run_of(bytes, at + 4, |byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit()
        }) >= 16
        && !is_word_at(bytes, end);
    is_key.then_some(end)
}

/// `\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36,}\b|\bgithub_pat_[A-Za-z0-9_]{22,}\b`.
fn github_token_at(bytes: &[u8], at: usize) -> Option<usize> {
    const PREFIXES: [&[u8]; 5] = [b"ghp_", b"gho_", b"ghu_", b"ghs_", b"ghr_"];
    if is_word_before(bytes, at) {
        return None;
    }
    if PREFIXES
        .iter()
        .any(|prefix| bytes[at..].starts_with(prefix))
    {
        let body = run_of(bytes, at + 4, |byte| byte.is_ascii_alphanumeric());
        let end = at + 4 + body;
        return (body >= 36 && !is_word_at(bytes, end)).then_some(end);
    }
    if !bytes[at..].starts_with(b"github_pat_") {
        return None;
    }
    let body = run_of(bytes, at + 11, is_word);
    (body >= 22).then_some(at + 11 + body)
}

/// `\bxox[baprs]-[A-Za-z0-9-]{10,}\b`: the longest run that ends at a word's edge.
fn slack_token_at(bytes: &[u8], at: usize) -> Option<usize> {
    let is_token = !is_word_before(bytes, at)
        && bytes[at..].starts_with(b"xox")
        && matches!(bytes.get(at + 3), Some(b'b' | b'a' | b'p' | b'r' | b's'))
        && bytes.get(at + 4) == Some(&b'-');
    if !is_token {
        return None;
    }
    let start = at + 5;
    let body = run_of(bytes, start, |byte| {
        byte.is_ascii_alphanumeric() || byte == b'-'
    });
    (10..=body)
        .rev()
        .map(|length| start + length)
        .find(|&end| is_word_edge(bytes, end))
}

/// `\bAIza[0-9A-Za-z_-]{35}\b`.
fn google_api_key_at(bytes: &[u8], at: usize) -> Option<usize> {
    let end = at + 39;
    let is_key = !is_word_before(bytes, at)
        && bytes[at..].starts_with(b"AIza")
        && (bytes.get(at + 4..end)).is_some_and(|key| key.iter().copied().all(is_token_character))
        && is_word_edge(bytes, end);
    is_key.then_some(end)
}

/// `\b[0-9a-fA-F]{33,}\b`: longer than a trace id (32) or a span id (16), which a model needs.
fn hex_secret_at(bytes: &[u8], at: usize) -> Option<usize> {
    if is_word_before(bytes, at) {
        return None;
    }
    let body = run_of(bytes, at, |byte| byte.is_ascii_hexdigit());
    let end = at + body;
    (body >= 33 && !is_word_at(bytes, end)).then_some(end)
}

/// `/\b(password|passwd|secret|api[_-]?key|access[_-]?token|authorization)\b(\s*[:=]\s*)("[^"]{4,}"|'[^']{4,}'|[^\s,;&]{4,})/i`,
/// keeping the key and what joins it to its value. Since #18592 the key may end a longer name
/// (`DB_PASSWORD`, `client_secret`), a token and an address's signature are secrets too
/// ([`names_a_token_or_signature`]), and an authorization header's scheme is no whole value.
fn key_value_secret_at(text: &str, at: usize) -> Option<PatternMatch> {
    // The alternatives in the pattern's order; each a whole word.
    const KEYS: [&[u8]; 10] = [
        b"password",
        b"passwd",
        b"secret",
        b"api_key",
        b"api-key",
        b"apikey",
        b"access_token",
        b"access-token",
        b"accesstoken",
        b"authorization",
    ];
    const LATER_KEYS: [&[u8]; 3] = [b"token", b"signature", b"sig"];
    let bytes = text.as_bytes();
    let before = byte_before_name(bytes, at);
    if before.is_some_and(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    let is_key = |key: &&&[u8]| {
        bytes
            .get(at..at + key.len())
            .is_some_and(|written| written.eq_ignore_ascii_case(key))
            && !is_word_at(bytes, at + key.len())
    };
    let key = KEYS.iter().find(is_key);
    let is_later_key = key.is_none();
    let key_end = at + key.or_else(|| LATER_KEYS.iter().find(is_key))?.len();
    if is_later_key && !names_a_token_or_signature(bytes, before, at, key_end) {
        return None;
    }
    let joint = skip_whitespace(text, key_end);
    if !matches!(bytes.get(joint), Some(b':' | b'=')) {
        return None;
    }
    let value_start = skip_whitespace(text, joint + 1);
    let rest = &text[value_start..];
    // What was hidden where the text comes from keeps its placeholder, and is not counted twice.
    let is_hidden = rest
        .trim_start_matches(['"', '\''])
        .starts_with("[redacted");
    if is_hidden && (is_later_key || before == Some(b'_')) {
        return None;
    }
    let mut value = secret_value_length(rest)?;
    if bytes[at..key_end].eq_ignore_ascii_case(b"authorization") {
        value += credential_after_scheme(rest, value);
    }
    Some((value_start + value, value_start - at))
}

/// How much of `rest` behind its first `scheme` bytes is the credential of an authorization
/// header (`Basic X`): none where it is hidden already, or a pair with a name of its own.
fn credential_after_scheme(rest: &str, scheme: usize) -> usize {
    let (scheme, after) = rest.split_at(scheme);
    let is_scheme = scheme
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    let credential = after.trim_start_matches([' ', '\t']);
    let blanks = after.len() - credential.len();
    let run = secret_run_length(credential);
    let is_pair = credential[..run].trim_end_matches('=').contains('=');
    if !is_scheme || blanks == 0 || run == 0 || is_pair || credential.starts_with("[redacted") {
        return 0;
    }
    blanks + run
}

/// The byte before the name that starts at `at`; a `&` that a JSON text writes as `\u0026` is one.
fn byte_before_name(bytes: &[u8], at: usize) -> Option<u8> {
    let before = &bytes[..at];
    if before.ends_with(br"\u0026") {
        return Some(b'&');
    }
    before.last().copied()
}

/// Whether the later key from `at` to `key_end` names a secret. `token` does as the end of a
/// longer name, and before a `=` that touches it: `Unexpected token: x` is a parser's. `sig` and
/// `signature` do in an address: who has it may do what it was signed for.
fn names_a_token_or_signature(bytes: &[u8], before: Option<u8>, at: usize, key_end: usize) -> bool {
    let is_assigned = bytes.get(key_end) == Some(&b'=');
    if bytes[at..key_end].eq_ignore_ascii_case(b"token") {
        return is_assigned || matches!(before, Some(b'_' | b'-' | b'.'));
    }
    is_assigned && matches!(before, Some(b'?' | b'&' | b';'))
}

/// `"[^"]{4,}"|'[^']{4,}'|[^\s,;&]{4,}`, its lengths counted in UTF-16 code units.
fn secret_value_length(rest: &str) -> Option<usize> {
    let utf16_length = |text: &str| text.encode_utf16().count();
    for quote in ['"', '\''] {
        let quoted = rest
            .strip_prefix(quote)
            .and_then(|inner| inner.find(quote).map(|close| &inner[..close]))
            .filter(|inner| utf16_length(inner) >= 4);
        if let Some(inner) = quoted {
            return Some(inner.len() + 2);
        }
    }
    let run = secret_run_length(rest);
    (utf16_length(&rest[..run]) >= 4).then_some(run)
}

/// `[^\s,;&]*`.
fn secret_run_length(rest: &str) -> usize {
    rest.find(|c: char| is_js_white_space(c) || matches!(c, ',' | ';' | '&'))
        .unwrap_or(rest.len())
}

/// The rules that find the ranges they hide themselves.
#[derive(Debug, Clone, Copy)]
enum Ranges {
    PrivateKey,
    Email,
    IpAddress,
    CreditCard,
    PhoneNumber,
    UsSsn,
}

impl Ranges {
    fn placeholder(self) -> &'static str {
        match self {
            Ranges::PrivateKey => "[redacted-private-key]",
            Ranges::Email => "[redacted-email]",
            Ranges::IpAddress => "[redacted-ip]",
            Ranges::CreditCard => "[redacted-card]",
            Ranges::PhoneNumber => "[redacted-phone]",
            Ranges::UsSsn => "[redacted-ssn]",
        }
    }

    /// Where the rule's values are in `text`, the value of the field `field` if it is one.
    fn find(self, text: &str, field: Option<&str>) -> Vec<(usize, usize)> {
        match self {
            Ranges::PrivateKey => private_key_blocks(text),
            Ranges::Email => redaction_readings::email_address_ranges(text),
            Ranges::IpAddress => redaction_readings::ip_address_ranges(text),
            Ranges::CreditCard => redaction_readings::card_number_ranges(text, field),
            Ranges::PhoneNumber => {
                redaction_readings::detected_number_ranges("phone-number", text, field)
            }
            Ranges::UsSsn => redaction_readings::detected_number_ranges("us-ssn", text, field),
        }
    }
}

/// Node's `findPrivateKeyBlocks`: each `-----BEGIN ... PRIVATE KEY-----` through the
/// `-----END ... PRIVATE KEY-----` after it. A block with no end, and every one after it, is
/// left as it is, as Node leaves it.
pub fn private_key_blocks(text: &str) -> Vec<(usize, usize)> {
    let mut blocks = Vec::new();
    let mut position = 0usize;
    while let Some((start, header_end)) = key_line(text, position, "-----BEGIN ") {
        let Some((_, footer_end)) = key_line(text, header_end, "-----END ") else {
            break;
        };
        blocks.push((start, footer_end));
        position = footer_end;
    }
    blocks
}

/// `/-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----/g` (or its `END`) from `from`: the first line's
/// start and end.
fn key_line(text: &str, from: usize, marker: &str) -> Option<(usize, usize)> {
    const KEY_LINE_END: &str = "PRIVATE KEY-----";
    let bytes = text.as_bytes();
    let mut search = from;
    while let Some(found) = text[search..].find(marker) {
        let start = search + found;
        let mut at = start + marker.len();
        loop {
            if text[at..].starts_with(KEY_LINE_END) {
                return Some((start, at + KEY_LINE_END.len()));
            }
            let word = run_of(bytes, at, |byte| {
                byte.is_ascii_uppercase() || byte.is_ascii_digit()
            });
            if word == 0 || bytes.get(at + word) != Some(&b' ') {
                break;
            }
            at += word + 1;
        }
        search = start + 1;
    }
    None
}

/// Node's `mergeRanges`: sorted, and those that overlap made one (those that only touch kept
/// apart).
fn merge_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.0 < last.1 => last.1 = last.1.max(range.1),
            _ => merged.push(range),
        }
    }
    merged
}

/// Node's `replaceRanges`: each range written over with the placeholder, and how many.
fn replace_ranges(text: &str, ranges: &[(usize, usize)], placeholder: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut at = 0usize;
    for &(start, end) in ranges {
        out.push_str(&text[at..start]);
        out.push_str(placeholder);
        at = end;
    }
    out.push_str(&text[at..]);
    (out, ranges.len())
}

// ----------------------------------------------------------------------------
// PercentDecodedText
// ----------------------------------------------------------------------------

/// Node's `MAX_PERCENT_DECODINGS`: a text whose escapes are escaped again is read through three
/// layers.
const MAX_PERCENT_DECODINGS: usize = 3;

/// One layer of a text's escapes read: where each character read from them stands in the text
/// read, and how much shorter than its escapes the text read is up to it. (Node counts in
/// UTF-16 code units, this port in bytes: the escapes are ASCII, so the two map a range to the
/// same characters.)
#[derive(Debug, Default)]
struct Decoding {
    readable: String,
    starts: Vec<usize>,
    extra_up_to: Vec<usize>,
    percents: Vec<usize>,
}

/// Node's `PercentDecodedText`: a text with its percent-escapes read, as Data Security reads a
/// URL, and the way back from a position in what was read to one in what was written.
#[derive(Debug)]
struct PercentDecodedText {
    readable: String,
    decodings: Vec<Decoding>,
}

impl PercentDecodedText {
    /// The text read, up to three layers deep; none when it holds no escape that reads as a
    /// character.
    fn read(text: &str) -> Option<Self> {
        let mut decodings: Vec<Decoding> = Vec::new();
        let mut starts: Vec<usize> = text.match_indices('%').map(|(at, _)| at).collect();
        let mut current = text.to_string();
        while decodings.len() < MAX_PERCENT_DECODINGS && !starts.is_empty() {
            let Some(decoding) = decode_once(&current, &starts) else {
                break;
            };
            current.clone_from(&decoding.readable);
            starts.clone_from(&decoding.percents);
            decodings.push(decoding);
        }
        let readable = decodings.last()?.readable.clone();
        Some(PercentDecodedText {
            readable,
            decodings,
        })
    }

    /// Node's `toWritten`: a position in the text read, in the text as written. (Node also maps
    /// a position inside a character read from escapes, half of a surrogate pair, to the end of
    /// its escapes; a position in a Rust string is always at a character's edge.)
    fn to_written(&self, position: usize) -> usize {
        self.decodings
            .iter()
            .rev()
            .fold(position, |at, decoding| decoding.written_position(at))
    }
}

impl Decoding {
    fn written_position(&self, position: usize) -> usize {
        let before = self.starts.partition_point(|&start| start < position);
        before
            .checked_sub(1)
            .map_or(position, |last| position + self.extra_up_to[last])
    }
}

fn hex_value(byte: u8) -> Option<u32> {
    char::from(byte).to_digit(16)
}

/// The byte a `%XX` at `at` writes.
fn escaped_byte_at(text: &[u8], at: usize) -> Option<u32> {
    if at + 2 >= text.len() {
        return None;
    }
    Some(hex_value(text[at + 1])? * 16 + hex_value(text[at + 2])?)
}

fn utf8_length_of(lead: u32) -> usize {
    match lead {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => 0,
    }
}

fn is_second_byte_of(lead: u32, second: u32) -> bool {
    if !(0x80..=0xbf).contains(&second) {
        return false;
    }
    match lead {
        0xe0 => second >= 0xa0,
        0xed => second <= 0x9f,
        0xf0 => second >= 0x90,
        0xf4 => second <= 0x8f,
        _ => true,
    }
}

/// The character the escapes from `starts[index]` on write, and how many escapes it takes: one
/// for ASCII, or the escapes of a whole, well-formed UTF-8 sequence written one after another.
fn escaped_character_at(text: &[u8], starts: &[usize], index: usize) -> Option<(char, usize)> {
    let at = starts[index];
    let lead = escaped_byte_at(text, at)?;
    if lead < 0x80 {
        return char::from_u32(lead).map(|read| (read, 1));
    }
    let length = utf8_length_of(lead);
    if length == 0 {
        return None;
    }
    let mut code_point = lead
        & match length {
            2 => 0x1f,
            3 => 0x0f,
            _ => 0x07,
        };
    for next in 1..length {
        let next_at = at + 3 * next;
        if starts.get(index + next) != Some(&next_at) {
            return None;
        }
        let byte = escaped_byte_at(text, next_at)?;
        let fits = if next == 1 {
            is_second_byte_of(lead, byte)
        } else {
            (0x80..=0xbf).contains(&byte)
        };
        if !fits {
            return None;
        }
        code_point = code_point * 64 + (byte & 0x3f);
    }
    char::from_u32(code_point).map(|read| (read, length))
}

/// One layer of `text`'s escapes read, from the `%`s at `starts`; none when none reads.
fn decode_once(text: &str, starts: &[usize]) -> Option<Decoding> {
    let bytes = text.as_bytes();
    let mut decoding = Decoding::default();
    let mut copied_up_to = 0usize;
    let mut extra = 0usize;
    let mut index = 0usize;
    while index < starts.len() {
        let at = starts[index];
        if at + 2 >= bytes.len() {
            break;
        }
        let Some((read, escapes)) = escaped_character_at(bytes, starts, index) else {
            index += 1;
            continue;
        };
        let written_length = 3 * escapes;
        decoding.readable.push_str(&text[copied_up_to..at]);
        decoding.starts.push(decoding.readable.len());
        if read == '%' {
            decoding.percents.push(decoding.readable.len());
        }
        decoding.readable.push(read);
        extra += written_length - read.len_utf8();
        decoding.extra_up_to.push(extra);
        copied_up_to = at + written_length;
        index += escapes;
    }
    if decoding.starts.is_empty() {
        return None;
    }
    decoding.readable.push_str(&text[copied_up_to..]);
    Some(decoding)
}

#[cfg(test)]
#[path = "redaction_tests.rs"]
mod coverage_tests;
