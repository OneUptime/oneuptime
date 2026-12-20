//! Telemetry leak fix shapes, template builder/aligner/masker, and record-to-place reader
//! (Node's `Types/DataSecurity/TelemetryLeakFix.ts`, `Utils/DataSecurity/TelemetryLeakTemplate.ts`,
//! and `Server/Utils/DataSecurity/Telemetry/TelemetryLeakPlaces.ts` at `9d77202ce4e`).
//!
//! Pure functions: no database, no network. Every text extracted from telemetry records is masked
//! by detectors, log error patterns, structured-line masking, multi-record alignment, and
//! `ou_data_classifier::code_words` unproven-word masking so raw values never leave OneUptime.

use super::scanner::TelemetrySampleSource;
use crate::data_security::ai::facts::sha256_hex;
use crate::data_security::ai::proposals::stable_json_text;
use crate::data_security::kinds::kind as store_kind;
use crate::data_security::rum_session_places::{
    is_rum_session_tag_location, RUM_SESSION_TAGS_PREFIX, RUM_SET_TAGS_CALL,
};
use ou_ai::code_task::source_links::normalize_path;
use ou_ai::insight_scan::log_pattern::LOG_ERROR_PATTERN_RULES;
use ou_data_classifier::code_words::other_languages::holds_japanese;
use ou_data_classifier::code_words::{is_code_word, japanese_word_parts, WordPart, WordPlace};
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::js::JsString;
use ou_data_classifier::text_scanner::{find_sensitive_values, Scanner, ScannerOptions};
use ou_database_agent::js::utf16_prefix;
use ou_telemetry::stack_trace_parser::parse_stack_trace_all_languages;
use regex_automata::meta::Regex;
use regex_automata::util::captures::Captures;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// Call-site vs redaction-step threshold (`MAX_CALL_SITE_PLACES`).
pub const MAX_CALL_SITE_PLACES: usize = 3;
/// Limits (`TelemetryLeakFix.ts`).
pub const MAX_TELEMETRY_LEAKS_PER_FIX: usize = 50;
pub const MAX_PLACES_PER_TELEMETRY_LEAK: usize = 5;
pub const MAX_TELEMETRY_LEAK_START_FILES: usize = 10;
pub const MAX_TELEMETRY_LEAK_ISSUES: usize = 20;
pub const MAX_TELEMETRY_LEAK_REDACTION_KEYS: usize = 50;
pub const MAX_TELEMETRY_LEAK_PATH_LENGTH: usize = 300;
pub const MAX_TELEMETRY_LEAK_NAME_LENGTH: usize = 200;
pub const MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH: usize = 240;
pub const MAX_TELEMETRY_LEAK_FRAMES: usize = 3;
pub const MAX_TEMPLATE_SOURCE_LENGTH: usize = 4_096;
pub const VALUE_PLACEHOLDER: &str = "<value>";
pub const RUM_IDENTIFY_CALL: &str = "identify";

const MAX_PLACEHOLDER_NAME_LENGTH: usize = 60;
const METRIC_NAME_LOCATION: &str = "name";
const RUM_USER_DETAILS_PREFIX: &str = "sessions.identifiedUser";
const SLOT_START: char = '\u{E000}';
const SLOT_END: char = '\u{E001}';

/// Service telemetry store kinds eligible for code fixes (`SERVICE_TELEMETRY_STORE_KINDS`).
pub const SERVICE_TELEMETRY_STORE_KINDS: [&str; 5] = [
    store_kind::TELEMETRY_LOGS,
    store_kind::TELEMETRY_TRACES,
    store_kind::TELEMETRY_EXCEPTIONS,
    store_kind::TELEMETRY_AI_CONVERSATIONS,
    store_kind::TELEMETRY_METRICS,
];

/// `TelemetryLeakSignal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TelemetryLeakSignal {
    Logs,
    Spans,
    Exceptions,
    AiCalls,
    Metrics,
    RumLogs,
    RumSpans,
    RumSessions,
}

impl TelemetryLeakSignal {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Logs => "Logs",
            Self::Spans => "Spans",
            Self::Exceptions => "Exceptions",
            Self::AiCalls => "AiCalls",
            Self::Metrics => "Metrics",
            Self::RumLogs => "RumLogs",
            Self::RumSpans => "RumSpans",
            Self::RumSessions => "RumSessions",
        }
    }

    pub const fn preview_word(self) -> &'static str {
        match self {
            Self::Logs | Self::RumLogs => "logs",
            Self::Spans | Self::RumSpans => "spans",
            Self::Exceptions => "exceptions",
            Self::AiCalls => "AI calls",
            Self::Metrics => "metrics",
            Self::RumSessions => "sessions",
        }
    }
}

/// `TelemetryLeakFixOwnerKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TelemetryLeakFixOwnerKind {
    Service,
    RumApplication,
}

impl TelemetryLeakFixOwnerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Service => "Service",
            Self::RumApplication => "RumApplication",
        }
    }
}

/// `TelemetryLeakHandling`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TelemetryLeakHandling {
    CallSite,
    RedactionStep,
}

impl TelemetryLeakHandling {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CallSite => "CallSite",
            Self::RedactionStep => "RedactionStep",
        }
    }
}

/// `TelemetryLeakFixStrategy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TelemetryLeakFixStrategy {
    CallSites,
    RedactionStep,
    CallSitesAndRedactionStep,
}

impl TelemetryLeakFixStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CallSites => "CallSites",
            Self::RedactionStep => "RedactionStep",
            Self::CallSitesAndRedactionStep => "CallSitesAndRedactionStep",
        }
    }
}

/// `getTelemetryLeakSignal`.
pub fn get_telemetry_leak_signal(kind: Option<&str>) -> Option<TelemetryLeakSignal> {
    match kind? {
        store_kind::TELEMETRY_LOGS => Some(TelemetryLeakSignal::Logs),
        store_kind::TELEMETRY_TRACES => Some(TelemetryLeakSignal::Spans),
        store_kind::TELEMETRY_EXCEPTIONS => Some(TelemetryLeakSignal::Exceptions),
        store_kind::TELEMETRY_AI_CONVERSATIONS => Some(TelemetryLeakSignal::AiCalls),
        store_kind::TELEMETRY_METRICS => Some(TelemetryLeakSignal::Metrics),
        _ => None,
    }
}

/// `getRumTelemetryLeakSignal`.
pub fn get_rum_telemetry_leak_signal(
    kind: Option<&str>,
    location: Option<&str>,
) -> Option<TelemetryLeakSignal> {
    if kind != Some(store_kind::TELEMETRY_SESSION_REPLAYS) {
        return None;
    }
    let at = location.unwrap_or_default().trim();
    for (prefix, signal) in [
        ("logs.attributes.", TelemetryLeakSignal::RumLogs),
        ("spans.attributes.", TelemetryLeakSignal::RumSpans),
        ("sessions.", TelemetryLeakSignal::RumSessions),
    ] {
        if at.starts_with(prefix) && at.len() > prefix.len() {
            return Some(signal);
        }
    }
    None
}

/// `getTelemetryLeakSignalOf`.
pub fn get_telemetry_leak_signal_of(
    kind: Option<&str>,
    location: Option<&str>,
) -> Option<TelemetryLeakSignal> {
    get_telemetry_leak_signal(kind).or_else(|| get_rum_telemetry_leak_signal(kind, location))
}

/// `getRumSessionKey`.
pub fn get_rum_session_key(location: &str) -> Option<String> {
    for prefix in [
        "sessions.identifiedUserTraits.",
        RUM_SESSION_TAGS_PREFIX,
        "sessions.attributes.",
    ] {
        if let Some(rest) = location.strip_prefix(prefix) {
            if !rest.is_empty() {
                return Some(utf16_prefix(rest, MAX_TELEMETRY_LEAK_PATH_LENGTH).to_string());
            }
        }
    }
    None
}

/// `TelemetryLeakFrame`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFrame {
    pub file_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_number: Option<u32>,
}

/// `TelemetryLeakPlace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakPlace {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<TelemetryLeakFrame>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_number: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exception_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recorder_call: Option<String>,
    pub record_count: usize,
}

/// `TelemetryLeakFixLeak`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFixLeak {
    pub issue_id: String,
    pub data_store_id: String,
    pub check_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finding_id: Option<String>,
    pub signal: TelemetryLeakSignal,
    pub data_type_id: String,
    pub data_type_name: String,
    pub is_secret: bool,
    pub location: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub is_masked_by_scrub_rule: bool,
    pub handling: TelemetryLeakHandling,
    pub places: Vec<TelemetryLeakPlace>,
}

/// `TelemetryLeakFixIssue`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFixIssue {
    pub issue_id: String,
    pub title: String,
    pub check_id: String,
    pub signal: TelemetryLeakSignal,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue_url: Option<String>,
}

/// `TelemetryLeakFixDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryLeakFixDecision {
    pub strategy: TelemetryLeakFixStrategy,
    pub place_count: usize,
    pub leaks: Vec<TelemetryLeakFixLeak>,
    pub redaction_keys: Vec<String>,
    pub redaction_data_types: Vec<String>,
}

/// `getTelemetryLeakPlaceKey`.
pub fn get_telemetry_leak_place_key(place: &TelemetryLeakPlace) -> Option<String> {
    if let Some(file_path) = place.file_path.as_deref().filter(|s| !s.is_empty()) {
        let at = match place.line_number {
            Some(line) => line.to_string(),
            None => place.function_name.clone().unwrap_or_default(),
        };
        return Some(format!("file:{file_path}:{at}"));
    }
    if let Some(template) = place.template.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!("template:{template}"));
    }
    if let Some(span_name) = place.span_name.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!(
            "span:{}:{span_name}",
            place.scope_name.as_deref().unwrap_or_default()
        ));
    }
    if let Some(metric_name) = place.metric_name.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!("metric:{metric_name}"));
    }
    if let Some(exception_type) = place.exception_type.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!("exception:{exception_type}"));
    }
    if let Some(recorder_call) = place.recorder_call.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!(
            "recorder:{recorder_call}:{}",
            place.page.as_deref().unwrap_or_default()
        ));
    }
    if let Some(page) = place.page.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!("page:{page}"));
    }
    None
}

/// `getTelemetryLeakPlaceKeys`.
pub fn get_telemetry_leak_place_keys(
    places: &[TelemetryLeakPlace],
    signal: TelemetryLeakSignal,
    location: &str,
) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for place in places {
        if let Some(key) = get_telemetry_leak_place_key(place) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    if keys.is_empty() {
        vec![format!("unplaced:{}:{location}", signal.as_str())]
    } else {
        keys
    }
}

/// `decideTelemetryLeakFix`.
pub fn decide_telemetry_leak_fix(leaks: Vec<TelemetryLeakFixLeak>) -> TelemetryLeakFixDecision {
    let mut places: HashSet<String> = HashSet::new();
    for leak in leaks.iter().filter(|l| !l.is_masked_by_scrub_rule) {
        for key in get_telemetry_leak_place_keys(&leak.places, leak.signal, &leak.location) {
            places.insert(key);
        }
    }
    let call_sites = places.len() <= MAX_CALL_SITE_PLACES;
    let decided: Vec<TelemetryLeakFixLeak> = leaks
        .into_iter()
        .map(|mut leak| {
            leak.handling = if !leak.is_masked_by_scrub_rule && call_sites {
                TelemetryLeakHandling::CallSite
            } else {
                TelemetryLeakHandling::RedactionStep
            };
            leak
        })
        .collect();

    let mut redaction_keys: Vec<String> = Vec::new();
    let mut redaction_data_types: Vec<String> = Vec::new();
    let mut redacted_count = 0usize;
    let mut has_call_sites = false;
    for leak in &decided {
        match leak.handling {
            TelemetryLeakHandling::CallSite => has_call_sites = true,
            TelemetryLeakHandling::RedactionStep => {
                redacted_count += 1;
                if let Some(key) = leak.key.as_deref().filter(|k| !k.is_empty()) {
                    if !redaction_keys.iter().any(|k| k == key) {
                        redaction_keys.push(key.to_string());
                    }
                } else if !redaction_data_types.contains(&leak.data_type_name) {
                    redaction_data_types.push(leak.data_type_name.clone());
                }
            }
        }
    }
    redaction_keys.truncate(MAX_TELEMETRY_LEAK_REDACTION_KEYS);
    let strategy = if redacted_count == 0 {
        TelemetryLeakFixStrategy::CallSites
    } else if has_call_sites {
        TelemetryLeakFixStrategy::CallSitesAndRedactionStep
    } else {
        TelemetryLeakFixStrategy::RedactionStep
    };

    TelemetryLeakFixDecision {
        strategy,
        place_count: places.len(),
        leaks: decided,
        redaction_keys,
        redaction_data_types,
    }
}

/// `getTelemetryLeakStartFiles`.
pub fn get_telemetry_leak_start_files(leaks: &[TelemetryLeakFixLeak]) -> Vec<String> {
    let mut counts: HashMap<&str, (usize, usize)> = HashMap::new();
    let mut order = 0usize;
    for leak in leaks {
        for place in &leak.places {
            let Some(file_path) = place.file_path.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let weight = place.record_count.max(1);
            match counts.get_mut(file_path) {
                Some((count, _)) => *count += weight,
                None => {
                    counts.insert(file_path, (weight, order));
                    order += 1;
                }
            }
        }
    }
    let mut ranked: Vec<(&str, usize, usize)> = counts
        .into_iter()
        .map(|(path, (count, first))| (path, count, first))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    ranked
        .into_iter()
        .take(MAX_TELEMETRY_LEAK_START_FILES)
        .map(|(path, _, _)| path.to_string())
        .collect()
}

/// `getTelemetryLeakFixLane`.
pub fn get_telemetry_leak_fix_lane(service_id: &str, repository_id: Option<&str>) -> String {
    format!(
        "tleak-{}-{}",
        service_id.to_lowercase(),
        repository_id.unwrap_or("none").to_lowercase()
    )
}

/// `getTelemetryLeakFixPlanKey`.
pub fn get_telemetry_leak_fix_plan_key(
    service_id: &str,
    repository_id: Option<&str>,
    leaks: &[TelemetryLeakFixLeak],
) -> String {
    let mut lines: Vec<String> = leaks
        .iter()
        .map(|leak| {
            format!(
                "{}|{}|{}|{}|{}",
                leak.issue_id.to_lowercase(),
                leak.signal.as_str(),
                leak.location,
                leak.data_type_id,
                leak.handling.as_str()
            )
        })
        .collect();
    lines.sort();
    let hash = sha256_hex(&lines.join("\n"));
    format!(
        "{}:{}",
        get_telemetry_leak_fix_lane(service_id, repository_id),
        &hash[..16]
    )
}

/// `getTelemetryLeakFixFingerprint`.
pub fn get_telemetry_leak_fix_fingerprint(
    service_id: &str,
    repository_id: Option<&str>,
    strategy: TelemetryLeakFixStrategy,
    leaks: &[TelemetryLeakFixLeak],
    start_files: &[String],
) -> String {
    let payload = json!({
        "serviceId": service_id.to_lowercase(),
        "repositoryId": repository_id.unwrap_or_default().to_lowercase(),
        "strategy": strategy.as_str(),
        "leaks": leaks.iter().map(|leak| json!({
            "issueId": leak.issue_id.to_lowercase(),
            "signal": leak.signal.as_str(),
            "location": leak.location,
            "dataTypeId": leak.data_type_id,
            "handling": leak.handling.as_str(),
            "places": leak.places,
        })).collect::<Vec<_>>(),
        "startFiles": start_files,
    });
    sha256_hex(&stable_json_text(&payload))[..16].to_string()
}

// ---------------------------------------------------------------------------
// TelemetryLeakTemplate.ts
// ---------------------------------------------------------------------------

static ERROR_PATTERN_REGEXES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    LOG_ERROR_PATTERN_RULES
        .iter()
        .filter_map(|rule| {
            Regex::new(rule.pattern)
                .ok()
                .map(|re| (re, rule.replacement))
        })
        .collect()
});

static ADDRESS_LIKE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"[^\s@"'<>(){}\[\],;=]+@[^\s@"'<>(){}\[\],;=]+\.[^\s@"'<>(){}\[\],;=]+"#).ok()
});
static MASKED_LIKE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"[^\s"'<>(){}\[\],;=]*\*{2,}[^\s"'<>(){}\[\],;=]*"#).ok());
static SLOT_PATTERN_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new("\u{E000}([a-z]+)\u{E001}").ok());
static BROKEN_SLOT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new("[\u{E000}\u{E001}][a-z]*").ok());
static KV_FIELD_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(^|\s)([A-Za-z_@][\w.@-]*)=("(?:[^"\\]|\\.)*"|\S+)"#).ok());
static TEMPLATE_WORD_SPLIT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:<[^<>]*>|[^\s<]|<)+").ok());
static TEMPLATE_PIECE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"<[^<>]{1,64}>|[\p{L}\p{N}]+(?:['’._-][\p{L}\p{N}]+)*").ok());
static CODE_WORD_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\p{L}{2,}").ok());
static PLACEHOLDER_STRIP_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"<[^<>]*>").ok());
static JSON_UNQUOTE_PLACEHOLDER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#""(<[^"<>]+>)""#).ok());

const MESSAGE_FIELDS: [&str; 17] = [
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

fn slot_name(mut index: usize) -> String {
    let mut name = String::new();
    loop {
        let ch = char::from(b'a' + (index % 26) as u8);
        name.insert(0, ch);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    name
}

/// `toTypePlaceholder`.
pub fn to_type_placeholder(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | '\r' | '\n' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = utf16_prefix(&collapsed, MAX_PLACEHOLDER_NAME_LENGTH);
    if trimmed.is_empty() {
        VALUE_PLACEHOLDER.to_string()
    } else {
        format!("<{trimmed}>")
    }
}

fn is_placeholder(text: &str) -> bool {
    let t = text.trim();
    if t.starts_with('<')
        && t.ends_with('>')
        && t.len() >= 3
        && !t[1..t.len() - 1].contains(['<', '>'])
    {
        return true;
    }
    if let Some(inner) = text
        .strip_prefix(SLOT_START)
        .and_then(|s| s.strip_suffix(SLOT_END))
    {
        return !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_lowercase());
    }
    false
}

fn re_replace_all(re: &Regex, hay: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(hay.len());
    let mut last = 0usize;
    for m in re.find_iter(hay) {
        out.push_str(&hay[last..m.start()]);
        out.push_str(replacement);
        last = m.end();
    }
    out.push_str(&hay[last..]);
    out
}

fn re_replace_captures<F>(re: &Regex, hay: &str, mut f: F) -> String
where
    F: FnMut(&Captures, &str) -> String,
{
    let mut out = String::with_capacity(hay.len());
    let mut last = 0usize;
    for caps in re.captures_iter(hay) {
        let Some(m) = caps.get_match() else {
            continue;
        };
        out.push_str(&hay[last..m.start()]);
        out.push_str(&f(&caps, hay));
        last = m.end();
    }
    out.push_str(&hay[last..]);
    out
}

fn cap_group<'a>(caps: &Captures, hay: &'a str, index: usize) -> Option<&'a str> {
    caps.get_group(index).map(|span| &hay[span.start..span.end])
}

fn normalize_error_pattern(text: &str) -> String {
    let mut out = text.to_string();
    for (re, replacement) in ERROR_PATTERN_REGEXES.iter() {
        out = re_replace_all(re, &out, replacement);
    }
    out.trim().chars().take(300).collect()
}

fn slot_values<F>(text: &str, scanner: &Scanner, name_of: &F) -> (String, HashMap<String, String>)
where
    F: Fn(&str) -> String,
{
    let js = JsString::from(text);
    let mut matches = find_sensitive_values(text, scanner);
    matches.sort_by_key(|m| (m.start, std::cmp::Reverse(m.end)));
    let mut placeholders: HashMap<String, String> = HashMap::new();
    let mut slotted = String::new();
    let mut pos = 0usize;
    for m in matches {
        if m.start < pos || m.end <= m.start {
            continue;
        }
        let name = slot_name(placeholders.len());
        placeholders.insert(name.clone(), to_type_placeholder(&name_of(&m.data_type_id)));
        if let Some(prefix) = js.units().get(pos..m.start) {
            slotted.push_str(&String::from_utf16_lossy(prefix));
        }
        slotted.push(SLOT_START);
        slotted.push_str(&name);
        slotted.push(SLOT_END);
        pos = m.end;
    }
    if let Some(tail) = js.units().get(pos..) {
        slotted.push_str(&String::from_utf16_lossy(tail));
    }
    (slotted, placeholders)
}

fn mask_json_value(value: Value, key: Option<&str>) -> Value {
    match value {
        Value::Array(items) => {
            Value::Array(items.into_iter().map(|v| mask_json_value(v, key)).collect())
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| {
                    let masked = mask_json_value(v, Some(&k));
                    (k, masked)
                })
                .collect(),
        ),
        Value::String(s) => {
            if key.is_some_and(|k| MESSAGE_FIELDS.contains(&k.to_lowercase().as_str()))
                || is_placeholder(&s)
            {
                Value::String(s)
            } else {
                Value::String(VALUE_PLACEHOLDER.to_string())
            }
        }
        Value::Null => Value::Null,
        Value::Bool(_) | Value::Number(_) => Value::String(VALUE_PLACEHOLDER.to_string()),
    }
}

fn mask_structured_line(slotted: &str) -> Option<String> {
    let trimmed = slotted.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        if let Ok(parsed @ Value::Object(_)) = serde_json::from_str::<Value>(trimmed) {
            let masked = mask_json_value(parsed, None);
            if let Ok(serialized) = serde_json::to_string(&masked) {
                let unquoted = match JSON_UNQUOTE_PLACEHOLDER_RE.as_ref() {
                    Some(re) => re_replace_captures(re, &serialized, |caps, hay| {
                        cap_group(caps, hay, 1).unwrap_or_default().to_string()
                    }),
                    None => serialized,
                };
                return Some(unquoted);
            }
        }
    }
    let re = KV_FIELD_RE.as_ref()?;
    let mut count = 0usize;
    let replaced = re_replace_captures(re, slotted, |caps, hay| {
        count += 1;
        let lead = cap_group(caps, hay, 1).unwrap_or("");
        let key = cap_group(caps, hay, 2).unwrap_or("");
        let val = cap_group(caps, hay, 3).unwrap_or("");
        if MESSAGE_FIELDS.contains(&key.to_lowercase().as_str()) {
            return format!("{lead}{key}={val}");
        }
        let bare = val
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(val);
        let out = if is_placeholder(bare) {
            bare
        } else {
            VALUE_PLACEHOLDER
        };
        format!("{lead}{key}={out}")
    });
    (count >= 2).then_some(replaced)
}

fn has_code_word_letters(template: &str) -> bool {
    let stripped = match PLACEHOLDER_STRIP_RE.as_ref() {
        Some(re) => re_replace_all(re, template, " "),
        None => template.to_string(),
    };
    CODE_WORD_RE
        .as_ref()
        .is_some_and(|re| re.is_match(&stripped))
}

/// `buildTelemetryLeakTemplate`.
pub fn build_telemetry_leak_template<F>(text: &str, scanner: &Scanner, name_of: &F) -> String
where
    F: Fn(&str) -> String,
{
    if text.trim().is_empty() {
        return String::new();
    }
    let source = utf16_prefix(text, MAX_TEMPLATE_SOURCE_LENGTH);
    let (slotted, placeholders) = slot_values(source, scanner, name_of);
    let structured = mask_structured_line(&slotted);
    let base = normalize_error_pattern(structured.as_deref().unwrap_or(&slotted));
    let mut template = match SLOT_PATTERN_RE.as_ref() {
        Some(re) => re_replace_captures(re, &base, |caps, hay| {
            cap_group(caps, hay, 1)
                .and_then(|name| placeholders.get(name))
                .map(String::as_str)
                .unwrap_or(VALUE_PLACEHOLDER)
                .to_string()
        }),
        None => base,
    };
    if let Some(re) = BROKEN_SLOT_RE.as_ref() {
        template = re_replace_all(re, &template, VALUE_PLACEHOLDER);
    }

    // Second pass over the template to catch anything that still reads as a sensitive value.
    let (again, again_placeholders) = slot_values(&template, scanner, name_of);
    template = match SLOT_PATTERN_RE.as_ref() {
        Some(re) => re_replace_captures(re, &again, |caps, hay| {
            cap_group(caps, hay, 1)
                .and_then(|name| again_placeholders.get(name))
                .map(String::as_str)
                .unwrap_or(VALUE_PLACEHOLDER)
                .to_string()
        }),
        None => again,
    };
    if let Some(re) = ADDRESS_LIKE_RE.as_ref() {
        template = re_replace_all(re, &template, VALUE_PLACEHOLDER);
    }
    if let Some(re) = MASKED_LIKE_RE.as_ref() {
        template = re_replace_all(re, &template, VALUE_PLACEHOLDER);
    }

    let cleaned: String = template
        .chars()
        .map(|c| {
            if (c as u32) <= 0x1F || (c as u32) == 0x7F {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut out = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.encode_utf16().count() > MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH {
        let prefix = utf16_prefix(&out, MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH - 1).trim_end();
        out = format!("{prefix}…");
    }

    if has_code_word_letters(&out) {
        out
    } else {
        String::new()
    }
}

/// `splitTemplateWords`.
pub fn split_template_words(template: &str) -> Vec<String> {
    TEMPLATE_WORD_SPLIT_RE
        .as_ref()
        .map(|re| {
            re.find_iter(template)
                .map(|m| template[m.start()..m.end()].to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn mask_word(word: &str) -> String {
    if is_placeholder(word) {
        return word.to_string();
    }
    let lead: String = word
        .chars()
        .take_while(|c| matches!(c, '(' | '"' | '\'' | '[' | '{'))
        .collect();
    let tail: String = word
        .chars()
        .rev()
        .take_while(|c| {
            matches!(
                c,
                ')' | '"' | '\'' | ']' | '}' | ',' | '.' | ':' | ';' | '!' | '?'
            )
        })
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{lead}{VALUE_PLACEHOLDER}{tail}")
}

/// `alignTelemetryLeakTemplates`.
pub fn align_telemetry_leak_templates(templates: &[String]) -> HashMap<String, String> {
    let mut distinct: Vec<&str> = Vec::new();
    for t in templates {
        if !t.is_empty() && !distinct.contains(&t.as_str()) {
            distinct.push(t.as_str());
        }
    }
    let words: Vec<Vec<String>> = distinct.iter().map(|t| split_template_words(t)).collect();
    // 0 = Kept, 1 = Word, 2 = Stretch
    let mut masks: Vec<Vec<u8>> = words.iter().map(|w| vec![0u8; w.len()]).collect();

    for left in 0..words.len() {
        for right in (left + 1)..words.len() {
            let a = &words[left];
            let b = &words[right];
            if a.len() == b.len() {
                for idx in 0..a.len() {
                    if a[idx] != b[idx] {
                        masks[left][idx] = masks[left][idx].max(1);
                        masks[right][idx] = masks[right][idx].max(1);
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
            for item in &mut masks[left][prefix..(a.len() - suffix)] {
                *item = 2;
            }
            for item in &mut masks[right][prefix..(b.len() - suffix)] {
                *item = 2;
            }
        }
    }

    let mut aligned: HashMap<String, String> = HashMap::new();
    for (idx, template) in distinct.into_iter().enumerate() {
        if masks[idx].iter().all(|&m| m == 0) {
            aligned.insert(template.to_string(), template.to_string());
            continue;
        }
        let mut kept: Vec<String> = Vec::new();
        for (at, word) in words[idx].iter().enumerate() {
            match masks[idx][at] {
                2 => {
                    if at == 0 || masks[idx][at - 1] != 2 {
                        kept.push(VALUE_PLACEHOLDER.to_string());
                    }
                }
                1 => kept.push(mask_word(word)),
                _ => kept.push(word.clone()),
            }
        }
        aligned.insert(template.to_string(), kept.join(" "));
    }
    aligned
}

fn starts_sentence(gap: &str, is_first: bool) -> bool {
    if is_first {
        return true;
    }
    let chars: Vec<char> = gap.chars().collect();
    let mut at = chars.len();
    while at > 0 {
        let ch = chars[at - 1];
        if ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | '«' | '“' | '‘' | '(' | '[' | '{')
        {
            at -= 1;
        } else {
            break;
        }
    }
    if at == 0 {
        return false;
    }
    let last = chars[at - 1];
    if matches!(
        last,
        '.' | '!' | '?' | ':' | ';' | '=' | '|' | ')' | ']' | '}' | '>'
    ) {
        return true;
    }
    matches!(last, '-' | '–' | '—') && at >= 2 && chars[at - 2].is_whitespace()
}

fn is_field_name(template: &str, start: usize, end: usize) -> bool {
    if template.as_bytes().get(end) == Some(&b'=') {
        return true;
    }
    if start == 0
        || template.as_bytes().get(start - 1) != Some(&b'"')
        || template.as_bytes().get(end) != Some(&b'"')
    {
        return false;
    }
    let rest = template.get(end + 1..).unwrap_or_default();
    rest.trim_start_matches(' ').starts_with(':')
}

fn mask_japanese_parts(parts: &[WordPart], joins_value_before: bool) -> (String, bool, bool) {
    let mut text = String::new();
    let mut ends_with_value = joins_value_before;
    for part in parts {
        if part.is_kept {
            text.push_str(&part.text);
            ends_with_value = false;
        } else {
            if !ends_with_value {
                text.push_str(VALUE_PLACEHOLDER);
            }
            ends_with_value = true;
        }
    }
    let starts_with_value = parts.first().is_some_and(|p| !p.is_kept);
    (text, starts_with_value, ends_with_value)
}

/// `maskUnprovenWords`.
pub fn mask_unproven_words(template: &str) -> String {
    if template.is_empty() {
        return String::new();
    }
    let Some(re) = TEMPLATE_PIECE_RE.as_ref() else {
        return String::new();
    };
    let mut masked = String::new();
    let mut copied_up_to = 0usize;
    let mut is_first = true;
    let mut ends_with_value = false;

    for m in re.find_iter(template) {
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
            keep = !parts.is_empty() && parts.iter().all(|p| p.is_kept);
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
        if let Some(parts) = japanese_parts.filter(|parts| parts.iter().any(|p| p.is_kept)) {
            let (text, starts_with_value, ends) = mask_japanese_parts(&parts, joins_value_before);
            if !(starts_with_value && joins_value_before) {
                masked.push_str(gap);
            }
            masked.push_str(&text);
            ends_with_value = ends;
            continue;
        }

        if joins_value_before {
            continue;
        }
        masked.push_str(gap);
        masked.push_str(VALUE_PLACEHOLDER);
        ends_with_value = true;
    }

    masked.push_str(&template[copied_up_to..]);
    if has_code_word_letters(&masked) {
        masked
    } else {
        String::new()
    }
}

/// `maskUnprovenNameParts`: masks unproven segments of a metric name between `.`, `_`, `-`, `/`, `:`.
pub fn mask_unproven_name_parts(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    let mut kept: Vec<String> = Vec::new();
    let mut chars = name.char_indices().peekable();
    while let Some(&(start, ch)) = chars.peek() {
        let is_sep = matches!(ch, '.' | '_' | '-' | '/' | ':');
        let mut end = start + ch.len_utf8();
        chars.next();
        while let Some(&(next_idx, next_ch)) = chars.peek() {
            if matches!(next_ch, '.' | '_' | '-' | '/' | ':') == is_sep {
                end = next_idx + next_ch.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let piece = &name[start..end];
        if is_sep
            || is_code_word(
                piece,
                WordPlace {
                    at_sentence_start: true,
                },
            )
        {
            kept.push(piece.to_string());
        } else if kept.len() >= 2 && kept[kept.len() - 2] == VALUE_PLACEHOLDER {
            kept.pop();
        } else {
            kept.push(VALUE_PLACEHOLDER.to_string());
        }
    }
    let masked = kept.join("");
    if has_code_word_letters(&masked) {
        masked
    } else {
        String::new()
    }
}

// ---------------------------------------------------------------------------
// TelemetryLeakPlaces.ts
// ---------------------------------------------------------------------------

fn read_cell(row: &Map<String, Value>, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn first_text(row: &Map<String, Value>, aliases: &[&str]) -> String {
    for alias in aliases {
        let text = read_cell(row, alias).trim().to_string();
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

fn read_line_number(value: &str) -> Option<u32> {
    let line: u64 = value.trim().parse().ok()?;
    (line > 0 && line < 10_000_000).then_some(line as u32)
}

fn read_clean_name(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| {
            if (c as u32) <= 0x1F || (c as u32) == 0x7F {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    utf16_prefix(&collapsed, MAX_TELEMETRY_LEAK_NAME_LENGTH).to_string()
}

/// `toLeakFilePath`.
pub fn to_leak_file_path(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let stripped = if value.len() >= 7 && value[..7].eq_ignore_ascii_case("file://") {
        &value[7..]
    } else {
        value
    };
    normalize_path(stripped)
        .map(|p| utf16_prefix(&p, MAX_TELEMETRY_LEAK_PATH_LENGTH).to_string())
        .unwrap_or_default()
}

fn read_code_location(row: &Map<String, Value>) -> TelemetryLeakPlace {
    let file_path = to_leak_file_path(&first_text(row, &["readFile1", "readFile2"]));
    let raw_fn = read_clean_name(&first_text(row, &["readFunction1", "readFunction2"]));
    let namespace = read_clean_name(&read_cell(row, "readNamespace"));
    let function_name = if raw_fn.is_empty() {
        String::new()
    } else if !namespace.is_empty() && !raw_fn.starts_with(&namespace) {
        read_clean_name(&format!("{namespace}.{raw_fn}"))
    } else {
        raw_fn
    };
    let line_number = read_line_number(&first_text(row, &["readLine1", "readLine2"]));
    let scope_name = read_clean_name(&read_cell(row, "readScope"));
    TelemetryLeakPlace {
        frames: None,
        file_path: (!file_path.is_empty()).then_some(file_path.clone()),
        function_name: (!function_name.is_empty()).then_some(function_name),
        line_number: (!file_path.is_empty()).then_some(line_number).flatten(),
        span_name: None,
        scope_name: (!scope_name.is_empty()).then_some(scope_name),
        exception_type: None,
        metric_name: None,
        template: None,
        page: None,
        recorder_call: None,
        record_count: 1,
    }
}

/// `readOwnFrames`: extracts up to `MAX_TELEMETRY_LEAK_FRAMES` in-app frames from `readFrames` or
/// `readStackTrace`.
pub fn read_own_frames(row: &Map<String, Value>) -> Vec<TelemetryLeakFrame> {
    let mut own: Vec<TelemetryLeakFrame> = Vec::new();
    let parsed_frames = read_cell(row, "readFrames");
    if !parsed_frames.is_empty() && parsed_frames != "[]" {
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&parsed_frames) {
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                if obj.get("inApp").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                let file_path = to_leak_file_path(
                    obj.get("fileName")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                );
                if file_path.is_empty() {
                    continue;
                }
                let fn_name = read_clean_name(
                    obj.get("functionName")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                );
                let line_number = obj
                    .get("lineNumber")
                    .and_then(Value::as_u64)
                    .filter(|&n| n > 0 && n < 10_000_000)
                    .map(|n| n as u32);
                own.push(TelemetryLeakFrame {
                    file_path,
                    function_name: (!fn_name.is_empty() && fn_name != "<anonymous>")
                        .then_some(fn_name),
                    line_number,
                });
                if own.len() >= MAX_TELEMETRY_LEAK_FRAMES {
                    return own;
                }
            }
        }
    }

    if own.is_empty() {
        let stack_trace = read_cell(row, "readStackTrace");
        if !stack_trace.is_empty() {
            for frame in parse_stack_trace_all_languages(&stack_trace) {
                if !frame.in_app {
                    continue;
                }
                let file_path = to_leak_file_path(&frame.file_name);
                if file_path.is_empty() {
                    continue;
                }
                let fn_name = read_clean_name(&frame.function_name);
                own.push(TelemetryLeakFrame {
                    file_path,
                    function_name: (!fn_name.is_empty() && fn_name != "<anonymous>")
                        .then_some(fn_name),
                    line_number: frame.line_number.filter(|&n| n > 0 && n < 10_000_000),
                });
                if own.len() >= MAX_TELEMETRY_LEAK_FRAMES {
                    break;
                }
            }
        }
    }
    own
}

/// `readLeakPlaceOfRow` + `readLeakPlaces`.
pub fn read_leak_places<F>(
    source: TelemetrySampleSource,
    rows: &[Map<String, Value>],
    location: &str,
    custom_detectors: &[DataTypeDetector],
    name_of: &F,
) -> Vec<TelemetryLeakPlace>
where
    F: Fn(&str) -> String,
{
    let scanner = Scanner::new(ScannerOptions {
        custom_detectors: custom_detectors.to_vec(),
        ..ScannerOptions::default()
    });
    let template_of = |text: &str| build_telemetry_leak_template(text, &scanner, name_of);

    let mut read: Vec<TelemetryLeakPlace> = Vec::new();
    for row in rows {
        let mut place = read_code_location(row);
        match source {
            TelemetrySampleSource::Logs => {
                let tmpl = template_of(&read_cell(row, "readBody"));
                place.template = (!tmpl.is_empty()).then_some(tmpl);
            }
            TelemetrySampleSource::Traces | TelemetrySampleSource::AiConversations => {
                let span = template_of(&read_cell(row, "readName"));
                place.span_name = (!span.is_empty()).then_some(span);
            }
            TelemetrySampleSource::Exceptions => {
                let frames = read_own_frames(row);
                if let Some(top) = frames.first() {
                    place.file_path = Some(top.file_path.clone());
                    if let Some(f) = top.function_name.as_ref() {
                        place.function_name = Some(f.clone());
                    }
                    if let Some(line) = top.line_number {
                        place.line_number = Some(line);
                    }
                }
                if !frames.is_empty() {
                    place.frames = Some(frames);
                }
                let exc_type = template_of(&read_clean_name(&read_cell(row, "readExceptionType")));
                place.exception_type = (!exc_type.is_empty()).then_some(exc_type);
                if location == "message" || location == "stackTrace" {
                    let tmpl = template_of(&read_cell(row, "readMessage"));
                    place.template = (!tmpl.is_empty()).then_some(tmpl);
                }
            }
            TelemetrySampleSource::Metrics => {
                let metric_name = read_cell(row, "readMetricName");
                let is_key = location != METRIC_NAME_LOCATION
                    && !metric_name.is_empty()
                    && find_sensitive_values(&metric_name, &scanner).is_empty();
                if is_key {
                    let clean = read_clean_name(&metric_name);
                    place.metric_name = (!clean.is_empty()).then_some(clean);
                } else {
                    let tmpl = template_of(&metric_name);
                    place.template = (!tmpl.is_empty()).then_some(tmpl);
                }
            }
            TelemetrySampleSource::RumLogs | TelemetrySampleSource::RumSpans => {
                if source == TelemetrySampleSource::RumLogs {
                    let tmpl = template_of(&read_cell(row, "readBody"));
                    place.template = (!tmpl.is_empty()).then_some(tmpl);
                } else {
                    let span = template_of(&read_cell(row, "readName"));
                    place.span_name = (!span.is_empty()).then_some(span);
                }
            }
            TelemetrySampleSource::RumSessions => {
                place.recorder_call = if location.starts_with(RUM_USER_DETAILS_PREFIX) {
                    Some(RUM_IDENTIFY_CALL.to_string())
                } else if is_rum_session_tag_location(Some(location)) {
                    Some(RUM_SET_TAGS_CALL.to_string())
                } else {
                    None
                };
            }
        }
        if get_telemetry_leak_place_key(&place).is_some() {
            read.push(place);
        }
    }

    // Align templates of the same file:line.
    let mut by_line: HashMap<String, Vec<String>> = HashMap::new();
    for place in &read {
        if let (Some(tmpl), Some(file), Some(line)) = (
            place.template.as_deref(),
            place.file_path.as_deref(),
            place.line_number,
        ) {
            by_line
                .entry(format!("{file}:{line}"))
                .or_default()
                .push(tmpl.to_string());
        }
    }
    let aligned: HashMap<String, HashMap<String, String>> = by_line
        .into_iter()
        .map(|(line, list)| (line, align_telemetry_leak_templates(&list)))
        .collect();

    let mut merged: HashMap<String, TelemetryLeakPlace> = HashMap::new();
    for mut place in read {
        let line_key = match (place.file_path.as_deref(), place.line_number) {
            (Some(file), Some(line)) => format!("{file}:{line}"),
            _ => String::new(),
        };
        place.template = place.template.as_deref().and_then(|t| {
            let candidate = aligned
                .get(&line_key)
                .and_then(|m| m.get(t))
                .map(String::as_str)
                .unwrap_or(t);
            let proven = mask_unproven_words(candidate);
            (!proven.is_empty()).then_some(proven)
        });
        place.span_name = place.span_name.as_deref().and_then(|s| {
            let proven = mask_unproven_words(s);
            (!proven.is_empty()).then_some(proven)
        });
        place.page = place.page.as_deref().and_then(|p| {
            let proven = mask_unproven_words(p);
            (!proven.is_empty()).then_some(proven)
        });
        place.metric_name = place.metric_name.as_deref().and_then(|m| {
            let proven = mask_unproven_name_parts(m);
            (!proven.is_empty()).then_some(proven)
        });

        let Some(key) = get_telemetry_leak_place_key(&place) else {
            continue;
        };
        match merged.get_mut(&key) {
            Some(existing) => existing.record_count += place.record_count,
            None => {
                merged.insert(key, place);
            }
        }
    }

    let mut out: Vec<TelemetryLeakPlace> = merged.into_values().collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.record_count));
    out.truncate(MAX_PLACES_PER_TELEMETRY_LEAK);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_builder_masks_sensitive_values_and_unproven_names() {
        let scanner = Scanner::new(ScannerOptions::default());
        let tmpl = build_telemetry_leak_template(
            "Payment declined for Ada Lovelace with email ada@example.com",
            &scanner,
            &|id| {
                if id == "email" {
                    "Email address".to_string()
                } else {
                    id.to_string()
                }
            },
        );
        assert!(!tmpl.contains("ada@example.com"));
        let proven = mask_unproven_words(&tmpl);
        assert!(!proven.contains("Ada"));
        assert!(!proven.contains("Lovelace"));
        assert!(proven.contains("Payment declined"));
    }

    #[test]
    fn decide_telemetry_leak_fix_switches_strategy_past_three_places() {
        let make_leak = |i: usize, masked: bool| TelemetryLeakFixLeak {
            issue_id: "i1".to_string(),
            data_store_id: "s1".to_string(),
            check_id: "pii-in-telemetry".to_string(),
            finding_id: Some(format!("f{i}")),
            signal: TelemetryLeakSignal::Logs,
            data_type_id: "email".to_string(),
            data_type_name: "Email address".to_string(),
            is_secret: false,
            location: format!("attributes.user.email_{i}"),
            key: Some(format!("user.email_{i}")),
            is_masked_by_scrub_rule: masked,
            handling: TelemetryLeakHandling::CallSite,
            places: vec![TelemetryLeakPlace {
                frames: None,
                file_path: Some(format!("src/file_{i}.ts")),
                function_name: None,
                line_number: Some(10),
                span_name: None,
                scope_name: None,
                exception_type: None,
                metric_name: None,
                template: None,
                page: None,
                recorder_call: None,
                record_count: 1,
            }],
        };

        let small = decide_telemetry_leak_fix(vec![make_leak(1, false), make_leak(2, false)]);
        assert_eq!(small.strategy, TelemetryLeakFixStrategy::CallSites);

        let mixed = decide_telemetry_leak_fix(vec![make_leak(1, false), make_leak(2, true)]);
        assert_eq!(
            mixed.strategy,
            TelemetryLeakFixStrategy::CallSitesAndRedactionStep
        );
        assert_eq!(mixed.redaction_keys, vec!["user.email_2"]);

        let many = decide_telemetry_leak_fix(vec![
            make_leak(1, false),
            make_leak(2, false),
            make_leak(3, false),
            make_leak(4, false),
        ]);
        assert_eq!(many.strategy, TelemetryLeakFixStrategy::RedactionStep);
    }
}
