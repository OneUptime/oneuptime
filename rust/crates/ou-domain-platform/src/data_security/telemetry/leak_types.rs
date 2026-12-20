//! Wire types and pure fix-strategy decision for Telemetry Leak Fix in Code (Node's
//! `Types/DataSecurity/TelemetryLeakFix.ts` at `9d77202ce4e`, `#10367`, `#10933`).
//!
//! Pure: the server, the Runner and the Dashboard read these shapes alike (`AIRun.taskContext
//! .telemetryLeakFix` and `POST /api/data-security-issue/:id/fix-plan`). Field names and enum
//! values match Node's wire contract verbatim.

use super::leak_template::MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH;
use crate::data_security::ai::facts::sha256_hex;
use crate::data_security::ai::proposals::stable_json_text;
use crate::data_security::kinds::kind;
use crate::data_security::rum_session_places::{
    rum_telemetry_leak_signal as rum_signal_only, RumTelemetryLeakSignal, RUM_SESSION_TAGS_PREFIX,
};
use ou_database_agent::js::utf16_prefix;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Most distinct places unmasked leaks may be written in before switching to a redaction step
/// (`MAX_CALL_SITE_PLACES`).
pub const MAX_CALL_SITE_PLACES: usize = 3;
/// Most leaks carried in one fix (`MAX_TELEMETRY_LEAKS_PER_FIX`).
pub const MAX_TELEMETRY_LEAKS_PER_FIX: usize = 50;
/// Most places kept per leak (`MAX_PLACES_PER_TELEMETRY_LEAK`).
pub const MAX_PLACES_PER_TELEMETRY_LEAK: usize = 5;
/// Most start files kept per fix (`MAX_TELEMETRY_LEAK_START_FILES`).
pub const MAX_TELEMETRY_LEAK_START_FILES: usize = 10;
/// Most issues listed on one fix (`MAX_TELEMETRY_LEAK_ISSUES`).
pub const MAX_TELEMETRY_LEAK_ISSUES: usize = 20;
/// Most redaction keys listed on one fix (`MAX_TELEMETRY_LEAK_REDACTION_KEYS`).
pub const MAX_TELEMETRY_LEAK_REDACTION_KEYS: usize = 50;
/// Longest file/key path kept (`MAX_TELEMETRY_LEAK_PATH_LENGTH`).
pub const MAX_TELEMETRY_LEAK_PATH_LENGTH: usize = 300;
/// Longest function/scope/span/metric/type name kept (`MAX_TELEMETRY_LEAK_NAME_LENGTH`).
pub const MAX_TELEMETRY_LEAK_NAME_LENGTH: usize = 200;
/// Most in-app frames kept per place (`MAX_TELEMETRY_LEAK_FRAMES`).
pub const MAX_TELEMETRY_LEAK_FRAMES: usize = 3;

/// Telemetry store kinds belonging to a service (`SERVICE_TELEMETRY_STORE_KINDS`).
pub const SERVICE_TELEMETRY_STORE_KINDS: &[&str] = &[
    kind::TELEMETRY_LOGS,
    kind::TELEMETRY_TRACES,
    kind::TELEMETRY_EXCEPTIONS,
    kind::TELEMETRY_AI_CONVERSATIONS,
    kind::TELEMETRY_METRICS,
];

/// Telemetry store kinds belonging to a RUM application (`RUM_TELEMETRY_STORE_KINDS`).
pub const RUM_TELEMETRY_STORE_KINDS: &[&str] = &[kind::TELEMETRY_SESSION_REPLAYS];

/// Signals telemetry leaks are found in (`TelemetryLeakSignal`).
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

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Logs" => Some(Self::Logs),
            "Spans" => Some(Self::Spans),
            "Exceptions" => Some(Self::Exceptions),
            "AiCalls" => Some(Self::AiCalls),
            "Metrics" => Some(Self::Metrics),
            "RumLogs" => Some(Self::RumLogs),
            "RumSpans" => Some(Self::RumSpans),
            "RumSessions" => Some(Self::RumSessions),
            _ => None,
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

/// Whose code a fix changes (`TelemetryLeakFixOwnerKind`).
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

/// How one leak is fixed (`TelemetryLeakHandling`).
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

/// How the pull request fixes the service's leaks as a whole (`TelemetryLeakFixStrategy`).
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

/// How the repository was chosen for a telemetry fix (`DataSecurityTelemetryFixRepositoryChoice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TelemetryFixRepositoryChoice {
    #[serde(rename = "stack-trace")]
    StackTrace,
    #[serde(rename = "service-leaks")]
    ServiceLeaks,
    #[serde(rename = "source-maps")]
    SourceMaps,
    #[serde(rename = "name-match")]
    NameMatch,
    #[serde(rename = "only-repository")]
    OnlyRepository,
}

/// Signal of a service telemetry store kind (`getTelemetryLeakSignal`).
pub fn telemetry_leak_signal(store_kind: Option<&str>) -> Option<TelemetryLeakSignal> {
    match store_kind? {
        kind::TELEMETRY_LOGS => Some(TelemetryLeakSignal::Logs),
        kind::TELEMETRY_TRACES => Some(TelemetryLeakSignal::Spans),
        kind::TELEMETRY_EXCEPTIONS => Some(TelemetryLeakSignal::Exceptions),
        kind::TELEMETRY_AI_CONVERSATIONS => Some(TelemetryLeakSignal::AiCalls),
        kind::TELEMETRY_METRICS => Some(TelemetryLeakSignal::Metrics),
        _ => None,
    }
}

/// Signal of a RUM session replay finding (`getRumTelemetryLeakSignal`).
pub fn rum_telemetry_leak_signal(
    store_kind: Option<&str>,
    location: Option<&str>,
) -> Option<TelemetryLeakSignal> {
    rum_signal_only(store_kind, location).map(|sig| match sig {
        RumTelemetryLeakSignal::RumLogs => TelemetryLeakSignal::RumLogs,
        RumTelemetryLeakSignal::RumSpans => TelemetryLeakSignal::RumSpans,
        RumTelemetryLeakSignal::RumSessions => TelemetryLeakSignal::RumSessions,
    })
}

/// Any finding's signal (`getTelemetryLeakSignalOf`).
pub fn telemetry_leak_signal_of(
    store_kind: Option<&str>,
    location: Option<&str>,
) -> Option<TelemetryLeakSignal> {
    telemetry_leak_signal(store_kind).or_else(|| rum_telemetry_leak_signal(store_kind, location))
}

const RUM_SESSION_KEY_PREFIXES: &[&str] = &[
    "sessions.identifiedUserTraits.",
    RUM_SESSION_TAGS_PREFIX,
    "sessions.attributes.",
];

/// Key a RUM session holds data under (`getRumSessionKey`).
pub fn rum_session_key(location: &str) -> Option<String> {
    for &prefix in RUM_SESSION_KEY_PREFIXES {
        if let Some(rest) = location.strip_prefix(prefix) {
            if !rest.is_empty() {
                return Some(utf16_prefix(rest, MAX_TELEMETRY_LEAK_PATH_LENGTH).to_string());
            }
        }
    }
    None
}

/// One in-app stack frame (`TelemetryLeakFrame`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFrame {
    pub file_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_number: Option<u32>,
}

/// One place a leak was written (`TelemetryLeakPlace`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakPlace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<TelemetryLeakFrame>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorder_call: Option<String>,
    pub record_count: u64,
}

impl TelemetryLeakPlace {
    pub fn empty(record_count: u64) -> Self {
        Self {
            frames: None,
            file_path: None,
            function_name: None,
            line_number: None,
            span_name: None,
            scope_name: None,
            exception_type: None,
            metric_name: None,
            template: None,
            page: None,
            recorder_call: None,
            record_count,
        }
    }
}

/// One leak before handling is decided (`TelemetryLeakToPlace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryLeakToPlace {
    pub issue_id: String,
    pub data_store_id: String,
    pub check_id: String,
    pub finding_id: Option<String>,
    pub signal: TelemetryLeakSignal,
    pub data_type_id: String,
    pub data_type_name: String,
    pub is_secret: bool,
    pub location: String,
    pub key: Option<String>,
    pub is_masked_by_scrub_rule: bool,
    pub places: Vec<TelemetryLeakPlace>,
}

/// One decided telemetry leak (`TelemetryLeakFixLeak`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFixLeak {
    pub issue_id: String,
    pub data_store_id: String,
    pub check_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding_id: Option<String>,
    pub signal: TelemetryLeakSignal,
    pub data_type_id: String,
    pub data_type_name: String,
    pub is_secret: bool,
    pub location: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub is_masked_by_scrub_rule: bool,
    pub handling: TelemetryLeakHandling,
    pub places: Vec<TelemetryLeakPlace>,
}

/// An issue fixed by a telemetry leak fix PR (`TelemetryLeakFixIssue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFixIssue {
    pub issue_id: String,
    pub title: String,
    pub check_id: String,
    pub signal: TelemetryLeakSignal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_url: Option<String>,
}

/// Pure fix strategy decision (`TelemetryLeakFixDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryLeakFixDecision {
    pub strategy: TelemetryLeakFixStrategy,
    pub place_count: usize,
    pub leaks: Vec<TelemetryLeakFixLeak>,
    pub redaction_keys: Vec<String>,
    pub redaction_data_types: Vec<String>,
}

/// Canonical deduplication key for a place (`getTelemetryLeakPlaceKey`).
pub fn telemetry_leak_place_key(place: &TelemetryLeakPlace) -> Option<String> {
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

/// Distinct place keys for one leak (`getTelemetryLeakPlaceKeys`).
pub fn telemetry_leak_place_keys(
    places: &[TelemetryLeakPlace],
    signal: TelemetryLeakSignal,
    location: &str,
) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for place in places {
        if let Some(key) = telemetry_leak_place_key(place) {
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

/// Decides call-site vs redaction-step handling (`decideTelemetryLeakFix`).
pub fn decide_telemetry_leak_fix(leaks: &[TelemetryLeakToPlace]) -> TelemetryLeakFixDecision {
    let mut places: HashSet<String> = HashSet::new();
    for leak in leaks.iter().filter(|l| !l.is_masked_by_scrub_rule) {
        for key in telemetry_leak_place_keys(&leak.places, leak.signal, &leak.location) {
            places.insert(key);
        }
    }
    let call_sites = places.len() <= MAX_CALL_SITE_PLACES;
    let decided: Vec<TelemetryLeakFixLeak> = leaks
        .iter()
        .map(|leak| TelemetryLeakFixLeak {
            issue_id: leak.issue_id.clone(),
            data_store_id: leak.data_store_id.clone(),
            check_id: leak.check_id.clone(),
            finding_id: leak.finding_id.clone(),
            signal: leak.signal,
            data_type_id: leak.data_type_id.clone(),
            data_type_name: leak.data_type_name.clone(),
            is_secret: leak.is_secret,
            location: leak.location.clone(),
            key: leak.key.clone(),
            is_masked_by_scrub_rule: leak.is_masked_by_scrub_rule,
            handling: if !leak.is_masked_by_scrub_rule && call_sites {
                TelemetryLeakHandling::CallSite
            } else {
                TelemetryLeakHandling::RedactionStep
            },
            places: leak.places.clone(),
        })
        .collect();

    let mut redaction_keys: Vec<String> = Vec::new();
    let mut redaction_data_types: Vec<String> = Vec::new();
    let mut redacted_count = 0usize;
    let mut has_call_sites = false;

    for leak in &decided {
        if leak.handling == TelemetryLeakHandling::CallSite {
            has_call_sites = true;
            continue;
        }
        redacted_count += 1;
        if let Some(key) = leak.key.as_deref().filter(|k| !k.is_empty()) {
            if !redaction_keys.iter().any(|existing| existing == key) {
                redaction_keys.push(key.to_string());
            }
        } else if !redaction_data_types
            .iter()
            .any(|existing| existing == &leak.data_type_name)
        {
            redaction_data_types.push(leak.data_type_name.clone());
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

/// Top start files ordered by total record count then first appearance
/// (`getTelemetryLeakStartFiles`).
pub fn telemetry_leak_start_files(leaks: &[TelemetryLeakFixLeak]) -> Vec<String> {
    let mut counts: HashMap<String, (u64, usize)> = HashMap::new();
    let mut order = 0usize;
    for leak in leaks {
        for place in &leak.places {
            let Some(file_path) = place.file_path.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let weight = place.record_count.max(1);
            if let Some(entry) = counts.get_mut(file_path) {
                entry.0 = entry.0.saturating_add(weight);
            } else {
                counts.insert(file_path.to_string(), (weight, order));
                order += 1;
            }
        }
    }
    let mut entries: Vec<(String, (u64, usize))> = counts.into_iter().collect();
    entries.sort_by(|left, right| {
        right
            .1
             .0
            .cmp(&left.1 .0)
            .then_with(|| left.1 .1.cmp(&right.1 .1))
    });
    entries
        .into_iter()
        .take(MAX_TELEMETRY_LEAK_START_FILES)
        .map(|(path, _)| path)
        .collect()
}

/// Proposal lane for a service/application telemetry fix (`getTelemetryLeakFixLane`).
pub fn telemetry_leak_fix_lane(service_id: &str, repository_id: Option<&str>) -> String {
    format!(
        "tleak-{}-{}",
        service_id.to_lowercase(),
        repository_id.unwrap_or("none").to_lowercase()
    )
}

/// Stable proposal planKey (`getTelemetryLeakFixPlanKey`).
pub fn telemetry_leak_fix_plan_key(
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
    let prefix: String = hash.chars().take(16).collect();
    format!(
        "{}:{prefix}",
        telemetry_leak_fix_lane(service_id, repository_id)
    )
}

/// 16-hex-char fingerprint of a shown telemetry leak fix plan (`getTelemetryLeakFixFingerprint`).
pub fn telemetry_leak_fix_fingerprint(
    service_id: &str,
    repository_id: Option<&str>,
    strategy: TelemetryLeakFixStrategy,
    leaks: &[TelemetryLeakFixLeak],
    start_files: &[String],
) -> String {
    let leak_values: Vec<Value> = leaks
        .iter()
        .map(|leak| {
            json!({
                "issueId": leak.issue_id.to_lowercase(),
                "signal": leak.signal.as_str(),
                "location": leak.location,
                "dataTypeId": leak.data_type_id,
                "handling": leak.handling.as_str(),
                "places": leak.places,
            })
        })
        .collect();
    let payload = json!({
        "serviceId": service_id.to_lowercase(),
        "repositoryId": repository_id.unwrap_or("").to_lowercase(),
        "strategy": strategy.as_str(),
        "leaks": leak_values,
        "startFiles": start_files,
    });
    sha256_hex(&stable_json_text(&payload))
        .chars()
        .take(16)
        .collect()
}

/// Reads a single `TelemetryLeakFrame` defensively from JSON (`readTelemetryLeakFrame`).
pub fn read_telemetry_leak_frame(value: &Value) -> Option<TelemetryLeakFrame> {
    let obj = value.as_object()?;
    let file_path = obj
        .get("filePath")
        .and_then(Value::as_str)
        .map(|s| {
            utf16_prefix(s, MAX_TELEMETRY_LEAK_PATH_LENGTH)
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty())?;
    let function_name = obj
        .get("functionName")
        .and_then(Value::as_str)
        .map(|s| {
            utf16_prefix(s, MAX_TELEMETRY_LEAK_NAME_LENGTH)
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty());
    let line_number = obj
        .get("lineNumber")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0 && n < 10_000_000)
        .and_then(|n| u32::try_from(n).ok());
    Some(TelemetryLeakFrame {
        file_path,
        function_name,
        line_number,
    })
}

/// Reads a `TelemetryLeakPlace` defensively from JSON (`readTelemetryLeakPlace`).
#[allow(dead_code)]
pub fn read_telemetry_leak_place(value: &Value) -> Option<TelemetryLeakPlace> {
    let obj = value.as_object()?;
    let read_opt = |key: &str, max: usize| -> Option<String> {
        obj.get(key)
            .and_then(Value::as_str)
            .map(|s| utf16_prefix(s, max).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let frames: Vec<TelemetryLeakFrame> = obj
        .get("frames")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(read_telemetry_leak_frame)
                .take(MAX_TELEMETRY_LEAK_FRAMES)
                .collect()
        })
        .unwrap_or_default();
    let place = TelemetryLeakPlace {
        frames: (!frames.is_empty()).then_some(frames),
        file_path: read_opt("filePath", MAX_TELEMETRY_LEAK_PATH_LENGTH),
        function_name: read_opt("functionName", MAX_TELEMETRY_LEAK_NAME_LENGTH),
        line_number: obj
            .get("lineNumber")
            .and_then(Value::as_u64)
            .filter(|&n| n > 0 && n < 10_000_000)
            .and_then(|n| u32::try_from(n).ok()),
        span_name: read_opt("spanName", MAX_TELEMETRY_LEAK_NAME_LENGTH),
        scope_name: read_opt("scopeName", MAX_TELEMETRY_LEAK_NAME_LENGTH),
        exception_type: read_opt("exceptionType", MAX_TELEMETRY_LEAK_NAME_LENGTH),
        metric_name: read_opt("metricName", MAX_TELEMETRY_LEAK_NAME_LENGTH),
        template: read_opt("template", MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH),
        page: read_opt("page", MAX_TELEMETRY_LEAK_TEMPLATE_LENGTH),
        recorder_call: read_opt("recorderCall", MAX_TELEMETRY_LEAK_NAME_LENGTH),
        record_count: obj.get("recordCount").and_then(Value::as_u64).unwrap_or(0),
    };
    telemetry_leak_place_key(&place).map(|_| place)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_leak(
        issue_id: &str,
        location: &str,
        key: Option<&str>,
        masked: bool,
        file: Option<&str>,
        line: Option<u32>,
    ) -> TelemetryLeakToPlace {
        let places = match file {
            Some(f) => {
                let mut p = TelemetryLeakPlace::empty(3);
                p.file_path = Some(f.to_string());
                p.line_number = line;
                vec![p]
            }
            None => Vec::new(),
        };
        TelemetryLeakToPlace {
            issue_id: issue_id.to_string(),
            data_store_id: "store-1".to_string(),
            check_id: "sensitive-data-in-telemetry".to_string(),
            finding_id: Some("finding-1".to_string()),
            signal: TelemetryLeakSignal::Logs,
            data_type_id: "email-address".to_string(),
            data_type_name: "Email address".to_string(),
            is_secret: false,
            location: location.to_string(),
            key: key.map(str::to_string),
            is_masked_by_scrub_rule: masked,
            places,
        }
    }

    #[test]
    fn decides_call_sites_redaction_step_and_hybrid_matching_node() {
        let leaks = vec![
            sample_leak("i1", "body", None, false, Some("src/a.ts"), Some(10)),
            sample_leak(
                "i2",
                "attributes.user.email",
                Some("user.email"),
                true,
                Some("src/b.ts"),
                Some(20),
            ),
        ];
        let decision = decide_telemetry_leak_fix(&leaks);
        assert_eq!(
            decision.strategy,
            TelemetryLeakFixStrategy::CallSitesAndRedactionStep
        );
        assert_eq!(decision.place_count, 1);
        assert_eq!(decision.leaks[0].handling, TelemetryLeakHandling::CallSite);
        assert_eq!(
            decision.leaks[1].handling,
            TelemetryLeakHandling::RedactionStep
        );
        assert_eq!(decision.redaction_keys, vec!["user.email"]);

        // Four distinct unmasked places -> whole fix switches to RedactionStep.
        let four = vec![
            sample_leak("i1", "body", None, false, Some("src/a.ts"), Some(1)),
            sample_leak("i1", "body", None, false, Some("src/b.ts"), Some(2)),
            sample_leak("i1", "body", None, false, Some("src/c.ts"), Some(3)),
            sample_leak("i1", "body", None, false, Some("src/d.ts"), Some(4)),
        ];
        let d4 = decide_telemetry_leak_fix(&four);
        assert_eq!(d4.strategy, TelemetryLeakFixStrategy::RedactionStep);
        assert_eq!(d4.place_count, 4);
        assert_eq!(d4.redaction_data_types, vec!["Email address"]);
    }

    #[test]
    fn computes_deterministic_plan_key_and_fingerprint() {
        let leaks = vec![sample_leak(
            "11111111-1111-1111-1111-111111111111",
            "attributes.user.email",
            Some("user.email"),
            false,
            Some("src/auth.ts"),
            Some(42),
        )];
        let d = decide_telemetry_leak_fix(&leaks);
        let starts = telemetry_leak_start_files(&d.leaks);
        assert_eq!(starts, vec!["src/auth.ts"]);
        let key = telemetry_leak_fix_plan_key("SVC-1", Some("REPO-1"), &d.leaks);
        assert!(key.starts_with("tleak-svc-1-repo-1:"));
        assert_eq!(key.len(), "tleak-svc-1-repo-1:".len() + 16);
        let fp =
            telemetry_leak_fix_fingerprint("SVC-1", Some("REPO-1"), d.strategy, &d.leaks, &starts);
        assert_eq!(fp.len(), 16);
        assert_eq!(
            fp,
            telemetry_leak_fix_fingerprint("svc-1", Some("repo-1"), d.strategy, &d.leaks, &starts)
        );
    }
}
