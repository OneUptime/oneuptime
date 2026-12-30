//! OpenTelemetry `feature_flag.*` evaluations, read out of what spans, span events, exceptions
//! and RUM sessions carry, and the deterministic comparison of one flag's variants
//! (`Common/Utils/Telemetry/FeatureFlagAttributes.ts`, #13214): which variant is the baseline,
//! and whether another regressed against it - its span error rate, p99 latency, exceptions per
//! span or RUM error sessions - past sample floors, ratios and absolute deltas.
//!
//! Of what an evaluation carries, the flag, its variant and the provider are kept: what the tool
//! says. Node's context id and reason are read by nothing that answers.

use std::cmp::Ordering;
use std::collections::HashMap;

use ou_sandbox::js::builtins::format_number_to_fixed;
use ou_sandbox::js::utf16::{utf16_len, utf16_slice};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{Map, Value};

use ou_model_hooks::js::trim as js_trim;

pub const FEATURE_FLAG_KEY_ATTRIBUTE: &str = "feature_flag.key";
const FEATURE_FLAG_VARIANT_ATTRIBUTE: &str = "feature_flag.variant";
const FEATURE_FLAG_RESULT_VARIANT_ATTRIBUTE: &str = "feature_flag.result.variant";
const FEATURE_FLAG_RESULT_VALUE_ATTRIBUTE: &str = "feature_flag.result.value";
const FEATURE_FLAG_PROVIDER_NAME_ATTRIBUTE: &str = "feature_flag.provider.name";
const FEATURE_FLAG_LEGACY_PROVIDER_NAME_ATTRIBUTE: &str = "feature_flag.provider_name";
pub const FEATURE_FLAGS_MAP_ATTRIBUTE: &str = "feature_flags";
const FEATURE_FLAGS_PREFIX: &str = "feature_flags.";

/// The span events of a flag's evaluation: OpenTelemetry's former name and its current one.
const FEATURE_FLAG_SPAN_EVENT_NAMES: [&str; 2] = ["feature_flag", "feature_flag.evaluation"];

/// The attribute keys a record that carries a flag has one of
/// (`FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS`).
pub const FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS: [&str; 7] = [
    FEATURE_FLAG_KEY_ATTRIBUTE,
    FEATURE_FLAG_VARIANT_ATTRIBUTE,
    FEATURE_FLAG_RESULT_VARIANT_ATTRIBUTE,
    FEATURE_FLAG_RESULT_VALUE_ATTRIBUTE,
    FEATURE_FLAG_PROVIDER_NAME_ATTRIBUTE,
    FEATURE_FLAG_LEGACY_PROVIDER_NAME_ATTRIBUTE,
    FEATURE_FLAGS_MAP_ATTRIBUTE,
];

/// A baseline's names, in lower case, the preferred first (`CONTROL_VARIANT_NAMES`).
const CONTROL_VARIANT_NAMES: [&str; 10] = [
    "false", "off", "control", "default", "disabled", "baseline", "0", "none", "original", "v0",
];

const MAX_FEATURE_FLAG_KEY_LENGTH: usize = 128;
const MAX_FEATURE_FLAG_VARIANT_LENGTH: usize = 128;
const MAX_FEATURE_FLAG_METADATA_LENGTH: usize = 128;
const MAX_FEATURE_FLAGS_PER_RECORD: usize = 32;
const MAX_NESTED_FLATTEN_DEPTH: usize = 4;
/// How long a flattened value may be: four variants' worth.
const MAX_FLATTENED_VALUE_LENGTH: usize = MAX_FEATURE_FLAG_VARIANT_LENGTH * 4;

/// One flag's variant, as a record carries it (`FeatureFlagEvaluation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    pub flag_key: String,
    pub variant: String,
    pub provider_name: Option<String>,
}

/// What a variant's cohort measured (`FeatureFlagVariantMetrics`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VariantMetrics {
    pub variant: String,
    pub span_count: u64,
    pub error_span_count: u64,
    pub p99_latency_ms: f64,
    pub exception_count: u64,
    /// Only when it had a RUM session.
    pub rum_session_count: Option<u64>,
    pub rum_error_session_count: Option<u64>,
    pub sample_trace_id: Option<String>,
    pub provider_name: Option<String>,
}

impl VariantMetrics {
    /// Its spans and RUM sessions together: how much it was used.
    pub fn volume(&self) -> u64 {
        self.span_count + self.rum_session_count.unwrap_or(0)
    }

    fn error_rate(&self) -> f64 {
        match self.span_count {
            0 => 0.0,
            spans => self.error_span_count as f64 / spans as f64,
        }
    }

    fn exception_rate(&self) -> f64 {
        match self.span_count {
            0 => 0.0,
            spans => self.exception_count as f64 / spans as f64,
        }
    }

    fn rum_error_rate(&self) -> Option<f64> {
        let sessions = self.rum_session_count.filter(|sessions| *sessions > 0)?;
        Some(self.rum_error_session_count.unwrap_or(0) as f64 / sessions as f64)
    }

    /// `isCohortEligible`: enough spans, or enough RUM sessions, to be compared.
    fn is_eligible(&self) -> bool {
        self.span_count >= MIN_SPANS_PER_VARIANT
            || self
                .rum_session_count
                .is_some_and(|sessions| sessions >= MIN_RUM_SESSIONS_PER_VARIANT)
    }
}

// The floors, ratios and deltas a regression has to pass (`DEFAULT_FEATURE_FLAG_COHORT_THRESHOLDS`):
// the ratios, and a delta against a baseline of none, times the comparison's sensitivity.
const MIN_SPANS_PER_VARIANT: u64 = 50;
const MIN_ERRORS_IN_SUSPECT: u64 = 10;
const ERROR_RATE_RATIO: f64 = 2.0;
const ERROR_RATE_MIN_DELTA_POINTS: f64 = 1.0;
const P99_LATENCY_RATIO: f64 = 1.5;
const P99_LATENCY_MIN_DELTA_MS: f64 = 100.0;
const MIN_EXCEPTIONS_IN_SUSPECT: u64 = 10;
const EXCEPTION_RATE_RATIO: f64 = 2.5;
const EXCEPTION_RATE_MIN_DELTA_POINTS: f64 = 1.0;
const MIN_RUM_SESSIONS_PER_VARIANT: u64 = 20;
const MIN_RUM_ERROR_SESSIONS_IN_SUSPECT: u64 = 5;
const RUM_ERROR_RATE_RATIO: f64 = 2.0;
const RUM_ERROR_RATE_MIN_DELTA_POINTS: f64 = 5.0;

/// A flag's verdict (`FeatureFlagComparisonVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Regression,
    Healthy,
    InsufficientData,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Regression => "regression",
            Self::Healthy => "healthy",
            Self::InsufficientData => "insufficient_data",
        }
    }
}

/// How a variant regressed against the baseline (`FeatureFlagVariantRegression`): the rates
/// to six decimals, the latencies and their delta to two, as Node kept them.
#[derive(Debug, Clone, PartialEq)]
pub struct Regression {
    pub suspect_variant: String,
    pub baseline_variant: String,
    pub signals: Vec<&'static str>,
    pub reasons: Vec<String>,
    pub summary: String,
    pub suspect_metrics: VariantMetrics,
    pub baseline_metrics: VariantMetrics,
    pub error_rate_baseline: f64,
    pub error_rate_suspect: f64,
    pub p99_baseline_ms: f64,
    pub p99_suspect_ms: f64,
    /// None when the baseline's p99 was 0.
    pub p99_ratio: Option<f64>,
    pub p99_delta_ms: f64,
    pub exception_rate_baseline: f64,
    pub exception_rate_suspect: f64,
    /// Only when the cohort had a RUM session.
    pub rum_error_rate_baseline: Option<f64>,
    pub rum_error_rate_suspect: Option<f64>,
    pub severity_score: f64,
}

/// One flag's variants compared (`FeatureFlagCohortComparison`).
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub flag_key: String,
    pub provider_name: Option<String>,
    pub service_id: Option<String>,
    pub service_name: Option<String>,
    pub verdict: Verdict,
    pub baseline_variant: Option<String>,
    pub variants: Vec<VariantMetrics>,
    pub regressions: Vec<Regression>,
    pub explanation: String,
}

/// What a flag is compared from (`CompareFeatureFlagVariantsInput`).
#[derive(Debug, Clone, Default)]
pub struct CompareInput {
    pub flag_key: String,
    pub variants: Vec<VariantMetrics>,
    pub provider_name: Option<String>,
    pub service_id: Option<String>,
    pub service_name: Option<String>,
    /// What the ratios are multiplied by (`sensitivityMultiplier`): the detector's tuning; at
    /// most 1, or no number, holds them as they are written.
    pub sensitivity_multiplier: f64,
}

/// `compareAscii`: JavaScript's `<` on two strings, which compares their UTF-16 units.
pub fn compare_ascii(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// JavaScript's `Math.round`.
pub fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `roundTo`: `value` to `decimals` places, as `Math.round` rounds.
fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    js_round(value * factor) / factor
}

/// `sanitizeText`: text, a true or false, or a finite number, as one line of plain text - its
/// tabs and line breaks a space, its control characters out, trimmed - cut to `max_length`
/// UTF-16 units; none for anything else, or when nothing is left.
fn sanitize_text(raw: &Value, max_length: usize) -> Option<String> {
    match raw {
        Value::String(text) => sanitize_str(text, max_length),
        Value::Bool(flag) => sanitize_str(&flag.to_string(), max_length),
        Value::Number(number) => number
            .as_f64()
            .filter(|number| number.is_finite())
            .and_then(|number| sanitize_str(&number_to_js_string(number), max_length)),
        _ => None,
    }
}

fn sanitize_str(text: &str, max_length: usize) -> Option<String> {
    let mut cleaned = String::with_capacity(text.len());
    let mut in_break = false;
    for c in text.chars() {
        // `/[\r\n\t]+/g` -> " ", then `/[\u0000-\u001f\u007f]/g` -> "".
        if matches!(c, '\r' | '\n' | '\t') {
            if !in_break {
                cleaned.push(' ');
            }
            in_break = true;
            continue;
        }
        in_break = false;
        if c < '\u{20}' || c == '\u{7f}' {
            continue;
        }
        cleaned.push(c);
    }
    let cleaned = js_trim(&cleaned);
    if cleaned.is_empty() {
        return None;
    }
    Some(match utf16_len(cleaned) > max_length {
        true => utf16_slice(cleaned, 0, max_length),
        false => cleaned.to_owned(),
    })
}

/// `unwrapOtlpAnyValue`: an OTLP `AnyValue`'s scalar - `stringValue`, `boolValue`, `intValue`,
/// `doubleValue` - or none when it is no such value.
fn unwrap_otlp_any_value(record: &Map<String, Value>) -> Option<&Value> {
    if let Some(text @ Value::String(_)) = record.get("stringValue") {
        return Some(text);
    }
    if let Some(flag @ Value::Bool(_)) = record.get("boolValue") {
        return Some(flag);
    }
    if let Some(int @ (Value::Number(_) | Value::String(_))) = record.get("intValue") {
        return Some(int);
    }
    if let Some(double @ Value::Number(_)) = record.get("doubleValue") {
        return Some(double);
    }
    None
}

/// `tryParseJson`: text that is a JSON object or list, read; none for anything else.
fn try_parse_json(raw: &str) -> Option<Value> {
    let trimmed = js_trim(raw);
    let is_object = trimmed.starts_with('{') && trimmed.ends_with('}');
    let is_list = trimmed.starts_with('[') && trimmed.ends_with(']');
    if !is_object && !is_list {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

/// Flattened attributes, in the order they were first met (a JavaScript `Map`).
#[derive(Debug, Default)]
struct Flat {
    entries: Vec<(String, String)>,
    index: HashMap<String, usize>,
}

impl Flat {
    fn has(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.index
            .get(key)
            .and_then(|at| self.entries.get(*at))
            .map(|(_, value)| value.as_str())
    }

    /// `Map.set`: a new key goes last; one already there keeps its place.
    fn set(&mut self, key: String, value: String) {
        match self.index.get(&key) {
            Some(at) => {
                if let Some(entry) = self.entries.get_mut(*at) {
                    entry.1 = value;
                }
            }
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push((key, value));
            }
        }
    }

    /// Sets `key` unless it is set already.
    fn keep_first(&mut self, key: String, value: &Value) {
        if let Some(scalar) = sanitize_text(value, MAX_FLATTENED_VALUE_LENGTH) {
            if !self.has(&key) {
                self.set(key, scalar);
            }
        }
    }

    /// The first of `keys` with a value that is text (`getFirstAttribute`).
    fn first_of(&self, keys: &[&str], max_length: usize) -> Option<String> {
        keys.iter()
            .filter_map(|key| self.get(key))
            .find_map(|value| sanitize_str(value, max_length))
    }

    /// The provider every evaluation of the record shares (`extractSharedFlagMetadata`).
    fn provider_name(&self) -> Option<String> {
        self.first_of(
            &[
                FEATURE_FLAG_PROVIDER_NAME_ATTRIBUTE,
                FEATURE_FLAG_LEGACY_PROVIDER_NAME_ATTRIBUTE,
            ],
            MAX_FEATURE_FLAG_METADATA_LENGTH,
        )
    }
}

/// `flattenAttributes`: ClickHouse's `Map(String, String)`, a nested JSON object or an OTLP
/// `KeyValue` list - or the JSON text of one - as one map of dotted keys to plain values.
fn flatten_attributes(raw: &Value) -> Flat {
    let mut flat = Flat::default();
    let parsed;
    let source = match raw {
        Value::String(text) => match try_parse_json(text) {
            Some(value) => {
                parsed = value;
                &parsed
            }
            None => return flat,
        },
        other => other,
    };
    match source {
        // The OTLP `KeyValue` list: `[{ key, value: { stringValue } }]`.
        Value::Array(items) => {
            for entry in items.iter().filter_map(Value::as_object) {
                let Some(key) = entry
                    .get("key")
                    .and_then(|key| sanitize_text(key, MAX_FEATURE_FLAG_KEY_LENGTH))
                else {
                    continue;
                };
                let value = entry.get("value").unwrap_or(&Value::Null);
                let unwrapped = value
                    .as_object()
                    .and_then(unwrap_otlp_any_value)
                    .unwrap_or(value);
                if let Some(scalar) = sanitize_text(unwrapped, MAX_FLATTENED_VALUE_LENGTH) {
                    flat.set(key, scalar);
                }
            }
        }
        Value::Object(object) => walk(object, "", 0, &mut flat),
        _ => {}
    }
    flat
}

fn walk(object: &Map<String, Value>, prefix: &str, depth: usize, flat: &mut Flat) {
    if depth > MAX_NESTED_FLATTEN_DEPTH {
        return;
    }
    for (raw_key, value) in object {
        let key = match prefix.is_empty() {
            true => raw_key.clone(),
            false => format!("{prefix}.{raw_key}"),
        };
        match value {
            Value::Null => {}
            Value::Object(inner) => match unwrap_otlp_any_value(inner) {
                Some(scalar) => flat.keep_first(key, scalar),
                None => walk(inner, &key, depth + 1, flat),
            },
            scalar => flat.keep_first(key, scalar),
        }
    }
}

/// `deduplicateEvaluations`: each (flag, variant) once, at most
/// `MAX_FEATURE_FLAGS_PER_RECORD` of them, a provider taken from a later one that names one.
fn deduplicate(evaluations: Vec<Evaluation>) -> Vec<Evaluation> {
    let mut kept: Vec<Evaluation> = Vec::new();
    let mut at: HashMap<(String, String), usize> = HashMap::new();
    for evaluation in evaluations {
        let composite = (evaluation.flag_key.clone(), evaluation.variant.clone());
        match at.get(&composite).copied() {
            Some(index) => {
                if let Some(existing) = kept.get_mut(index) {
                    if existing.provider_name.is_none() {
                        existing.provider_name = evaluation.provider_name;
                    }
                }
            }
            None if kept.len() >= MAX_FEATURE_FLAGS_PER_RECORD => {}
            None => {
                at.insert(composite, kept.len());
                kept.push(evaluation);
            }
        }
    }
    kept
}

/// `extractFeatureFlagsFromAttributes`: the evaluations an attribute map holds - OpenTelemetry's
/// one flag (`feature_flag.key` and its variant), `feature_flags.<key>` attributes, and a JSON
/// `feature_flags` map.
pub fn evaluations_in_attributes(attributes: &Value) -> Vec<Evaluation> {
    let flat = flatten_attributes(attributes);
    if flat.entries.is_empty() {
        return Vec::new();
    }
    let provider_name = flat.provider_name();
    let evaluation = |flag_key: String, variant: String| Evaluation {
        flag_key,
        variant,
        provider_name: provider_name.clone(),
    };
    let mut evaluations = Vec::new();
    let flag_key = flat.first_of(&[FEATURE_FLAG_KEY_ATTRIBUTE], MAX_FEATURE_FLAG_KEY_LENGTH);
    let variant = flat.first_of(
        &[
            FEATURE_FLAG_RESULT_VARIANT_ATTRIBUTE,
            FEATURE_FLAG_VARIANT_ATTRIBUTE,
            FEATURE_FLAG_RESULT_VALUE_ATTRIBUTE,
        ],
        MAX_FEATURE_FLAG_VARIANT_LENGTH,
    );
    if let (Some(flag_key), Some(variant)) = (flag_key, variant) {
        evaluations.push(evaluation(flag_key, variant));
    }
    for (key, value) in &flat.entries {
        let Some(derived) = key.strip_prefix(FEATURE_FLAGS_PREFIX) else {
            continue;
        };
        if let (Some(flag_key), Some(variant)) = (
            sanitize_str(derived, MAX_FEATURE_FLAG_KEY_LENGTH),
            sanitize_str(value, MAX_FEATURE_FLAG_VARIANT_LENGTH),
        ) {
            evaluations.push(evaluation(flag_key, variant));
        }
    }
    if let Some(Value::Object(map)) = flat
        .get(FEATURE_FLAGS_MAP_ATTRIBUTE)
        .filter(|raw| !raw.is_empty())
        .and_then(try_parse_json)
    {
        for (raw_key, raw_variant) in &map {
            if let (Some(flag_key), Some(variant)) = (
                sanitize_str(raw_key, MAX_FEATURE_FLAG_KEY_LENGTH),
                sanitize_text(raw_variant, MAX_FEATURE_FLAG_VARIANT_LENGTH),
            ) {
                evaluations.push(evaluation(flag_key, variant));
            }
        }
    }
    deduplicate(evaluations)
}

/// `extractFeatureFlagsFromSpanEvents`: the evaluations of a span's `feature_flag` and
/// `feature_flag.evaluation` events, a list of them or its JSON text.
fn evaluations_in_span_events(events: &Value) -> Vec<Evaluation> {
    let parsed;
    let events = match events {
        Value::String(text) => match try_parse_json(text) {
            Some(value) => {
                parsed = value;
                &parsed
            }
            None => return Vec::new(),
        },
        other => other,
    };
    let Some(events) = events.as_array() else {
        return Vec::new();
    };
    let mut extracted = Vec::new();
    for event in events {
        let parsed_event;
        let event = match event {
            Value::String(text) => match try_parse_json(text) {
                Some(value) => {
                    parsed_event = value;
                    &parsed_event
                }
                None => continue,
            },
            other => other,
        };
        let Some(record) = event.as_object() else {
            continue;
        };
        let is_flag = record
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| {
                FEATURE_FLAG_SPAN_EVENT_NAMES.contains(&js_trim(name).to_lowercase().as_str())
            });
        if is_flag {
            extracted.extend(evaluations_in_attributes(
                record.get("attributes").unwrap_or(&Value::Null),
            ));
        }
    }
    deduplicate(extracted)
}

/// `extractFeatureFlagsFromSpan`: a span's evaluations, of its attributes and of its events, each
/// (flag, variant) once; an event that names no provider takes the span's.
pub fn evaluations_in_span(attributes: &Value, events: &Value) -> Vec<Evaluation> {
    let mut all = evaluations_in_attributes(attributes);
    let mut from_events = evaluations_in_span_events(events);
    if !from_events.is_empty() && is_truthy(attributes) {
        let span_provider = flatten_attributes(attributes).provider_name();
        for event in &mut from_events {
            if event.provider_name.is_none() {
                event.provider_name.clone_from(&span_provider);
            }
        }
    }
    all.extend(from_events);
    deduplicate(all)
}

/// Whether JavaScript reads `value` as true.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `computeLatencyPercentileMs`: the nearest-rank percentile of durations sorted from the
/// shortest, to the hundredth.
pub fn latency_percentile_ms(sorted_ms: &[f64], percentile: f64) -> f64 {
    let Some(last) = sorted_ms.len().checked_sub(1) else {
        return 0.0;
    };
    let rank = (percentile.clamp(0.0, 1.0) * sorted_ms.len() as f64).ceil() - 1.0;
    let index = (rank.max(0.0) as usize).min(last);
    js_round(sorted_ms.get(index).copied().unwrap_or(0.0) * 100.0) / 100.0
}

/// `toFixed(digits)`, with `/0+$/` and then `/\.$/` taken off.
fn fixed_without_zeros(value: f64, digits: usize) -> String {
    let fixed = format_number_to_fixed(value, digits);
    let trimmed = fixed.trim_end_matches('0');
    trimmed.strip_suffix('.').unwrap_or(trimmed).to_owned()
}

/// `toFixed(1)`, with `/\.0$/` taken off.
fn fixed_one(value: f64) -> String {
    let fixed = format_number_to_fixed(value, 1);
    match fixed.strip_suffix(".0") {
        Some(whole) => whole.to_owned(),
        None => fixed,
    }
}

/// `formatFlagRatePercent`: a rate as a percentage, to the hundredth under 1%, else the tenth.
pub fn format_rate_percent(rate: f64) -> String {
    let percent = rate.max(0.0) * 100.0;
    if percent == 0.0 {
        return "0%".to_owned();
    }
    if percent < 1.0 {
        return format!("{}%", fixed_without_zeros(percent, 2));
    }
    format!("{}%", fixed_one(percent))
}

/// `formatFlagLatencyMs`: a latency kept on one line with its unit, a no-break space between them.
pub fn format_latency_ms(ms: f64) -> String {
    if ms < 1000.0 {
        return format!("{}\u{a0}ms", number_to_js_string(js_round(ms)));
    }
    format!("{}\u{a0}s", fixed_without_zeros(ms / 1000.0, 2))
}

/// `formatRatio`.
fn format_ratio(ratio: f64) -> String {
    if ratio >= 10.0 {
        return format!("{}x", number_to_js_string(js_round(ratio * 10.0) / 10.0));
    }
    format!("{}x", fixed_one(ratio))
}

/// `, 2.5x` when there is a ratio; nothing when the baseline had none of it.
fn ratio_suffix(ratio: Option<f64>) -> String {
    ratio.map_or_else(String::new, |ratio| format!(", {}", format_ratio(ratio)))
}

/// The rate a cohort is judged healthy by: of its spans, or of its RUM sessions when it was
/// compared on them alone.
fn health_rate(variant: &VariantMetrics) -> f64 {
    if variant.span_count >= MIN_SPANS_PER_VARIANT {
        variant.error_rate()
    } else {
        variant.rum_error_rate().unwrap_or(0.0)
    }
}

/// `selectBaselineVariant`: of the eligible cohorts, a control's name - the earliest in
/// [`CONTROL_VARIANT_NAMES`], then the most spans, then by name - else the busiest of the
/// healthy ones (within 2 points of the lowest error rate), then the fewest errors, then the
/// lowest p99, then by name.
fn select_baseline(variants: &[VariantMetrics]) -> Option<&VariantMetrics> {
    let eligible: Vec<&VariantMetrics> = variants.iter().filter(|v| v.is_eligible()).collect();
    if eligible.is_empty() {
        return None;
    }
    let mut controls: Vec<(usize, &VariantMetrics)> = eligible
        .iter()
        .filter_map(|variant| {
            let name = js_trim(&variant.variant).to_lowercase();
            CONTROL_VARIANT_NAMES
                .iter()
                .position(|control| *control == name)
                .map(|priority| (priority, *variant))
        })
        .collect();
    if !controls.is_empty() {
        controls.sort_by(|(a_priority, a), (b_priority, b)| {
            a_priority
                .cmp(b_priority)
                .then(b.span_count.cmp(&a.span_count))
                .then_with(|| compare_ascii(&a.variant, &b.variant))
        });
        return controls.first().map(|(_, variant)| *variant);
    }
    let lowest = eligible
        .iter()
        .map(|variant| health_rate(variant))
        .fold(f64::INFINITY, f64::min);
    let healthy: Vec<&VariantMetrics> = eligible
        .iter()
        .copied()
        .filter(|variant| health_rate(variant) - lowest <= 0.02)
        .collect();
    let mut pool = match healthy.is_empty() {
        true => eligible,
        false => healthy,
    };
    pool.sort_by(|a, b| {
        b.volume()
            .cmp(&a.volume())
            .then_with(|| {
                let delta = a.error_rate() - b.error_rate();
                match delta.abs() > 1e-9 {
                    true => delta.partial_cmp(&0.0).unwrap_or(Ordering::Equal),
                    false => Ordering::Equal,
                }
            })
            .then_with(|| {
                a.p99_latency_ms
                    .partial_cmp(&b.p99_latency_ms)
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| compare_ascii(&a.variant, &b.variant))
    });
    pool.first().copied()
}

/// What a check found: the signal, the words that say it, and what it adds to the severity.
type Signal = (&'static str, String, f64);

/// The span checks of `candidate` against `baseline`: its error rate, its p99 latency and its
/// exceptions per span.
fn span_signals(
    candidate: &VariantMetrics,
    baseline: &VariantMetrics,
    sensitivity: f64,
) -> Vec<Signal> {
    let mut signals = Vec::new();
    let written = number_to_js_string;

    let error_baseline = baseline.error_rate();
    let error_suspect = candidate.error_rate();
    let error_delta = round_to((error_suspect - error_baseline) * 100.0, 2);
    let error_ratio = (error_baseline > 0.0).then(|| round_to(error_suspect / error_baseline, 2));
    let error_delta_needed = if error_baseline == 0.0 {
        ERROR_RATE_MIN_DELTA_POINTS * sensitivity
    } else {
        ERROR_RATE_MIN_DELTA_POINTS
    };
    if candidate.error_span_count >= MIN_ERRORS_IN_SUSPECT
        && error_suspect >= error_baseline * (ERROR_RATE_RATIO * sensitivity)
        && error_delta >= error_delta_needed
    {
        signals.push((
            "error_rate",
            format!(
                "span error rate {} -> {} (+{} pp{}, {}/{} spans)",
                format_rate_percent(error_baseline),
                format_rate_percent(error_suspect),
                written(error_delta),
                ratio_suffix(error_ratio),
                candidate.error_span_count,
                candidate.span_count
            ),
            50.0 + (error_delta * 2.0).min(50.0),
        ));
    }

    let p99_baseline = baseline.p99_latency_ms.max(0.0);
    let p99_suspect = candidate.p99_latency_ms.max(0.0);
    let p99_delta = round_to(p99_suspect - p99_baseline, 2);
    let p99_ratio = (p99_baseline > 0.0).then(|| round_to(p99_suspect / p99_baseline, 2));
    let slower = match p99_baseline > 0.0 {
        true => {
            p99_suspect >= p99_baseline * (P99_LATENCY_RATIO * sensitivity)
                && p99_delta >= P99_LATENCY_MIN_DELTA_MS
        }
        false => p99_suspect >= P99_LATENCY_MIN_DELTA_MS * sensitivity,
    };
    if slower {
        // `(p99Ratio || 2)`: no ratio, or none to speak of, counts as twice as slow.
        let ratio = p99_ratio.filter(|ratio| *ratio != 0.0).unwrap_or(2.0);
        signals.push((
            "p99_latency",
            format!(
                "p99 latency {} -> {} (+{}{})",
                format_latency_ms(p99_baseline),
                format_latency_ms(p99_suspect),
                format_latency_ms(p99_delta),
                ratio_suffix(p99_ratio)
            ),
            30.0 + (ratio * 10.0).min(40.0),
        ));
    }

    let exception_baseline = baseline.exception_rate();
    let exception_suspect = candidate.exception_rate();
    let exception_delta = round_to((exception_suspect - exception_baseline) * 100.0, 2);
    let exception_ratio =
        (exception_baseline > 0.0).then(|| round_to(exception_suspect / exception_baseline, 2));
    let exception_delta_needed = if exception_baseline == 0.0 {
        EXCEPTION_RATE_MIN_DELTA_POINTS * sensitivity
    } else {
        EXCEPTION_RATE_MIN_DELTA_POINTS
    };
    if candidate.exception_count >= MIN_EXCEPTIONS_IN_SUSPECT
        && exception_suspect >= exception_baseline * (EXCEPTION_RATE_RATIO * sensitivity)
        && exception_delta >= exception_delta_needed
    {
        signals.push((
            "exception_rate",
            format!(
                "exception rate {} -> {} (+{} pp{}, {} exceptions)",
                format_rate_percent(exception_baseline),
                format_rate_percent(exception_suspect),
                written(exception_delta),
                ratio_suffix(exception_ratio),
                candidate.exception_count
            ),
            45.0 + (exception_delta * 2.0).min(45.0),
        ));
    }
    signals
}

/// The RUM check of `candidate` against `baseline`: its sessions with an error.
fn rum_signal(
    candidate: &VariantMetrics,
    baseline: &VariantMetrics,
    sensitivity: f64,
) -> Option<Signal> {
    let both_have_sessions = [candidate, baseline]
        .iter()
        .all(|variant| variant.rum_session_count.unwrap_or(0) >= MIN_RUM_SESSIONS_PER_VARIANT);
    if !both_have_sessions {
        return None;
    }
    let rum_baseline = baseline.rum_error_rate()?;
    let rum_suspect = candidate.rum_error_rate()?;
    let delta = round_to((rum_suspect - rum_baseline) * 100.0, 2);
    let errored = candidate.rum_error_session_count.unwrap_or(0);
    let delta_needed = if rum_baseline == 0.0 {
        RUM_ERROR_RATE_MIN_DELTA_POINTS * sensitivity
    } else {
        RUM_ERROR_RATE_MIN_DELTA_POINTS
    };
    if errored < MIN_RUM_ERROR_SESSIONS_IN_SUSPECT
        || rum_suspect < rum_baseline * (RUM_ERROR_RATE_RATIO * sensitivity)
        || delta < delta_needed
    {
        return None;
    }
    let ratio = (rum_baseline > 0.0).then(|| round_to(rum_suspect / rum_baseline, 2));
    Some((
        "rum_error_rate",
        format!(
            "RUM error session rate {} -> {} (+{} pp{}, {}/{} sessions)",
            format_rate_percent(rum_baseline),
            format_rate_percent(rum_suspect),
            number_to_js_string(delta),
            ratio_suffix(ratio),
            errored,
            candidate.rum_session_count.unwrap_or(0)
        ),
        35.0 + delta.min(35.0),
    ))
}

/// `compareFeatureFlagVariants`: one flag's variants, each compared with the baseline - span
/// error rate, p99 latency, exceptions per span and RUM error sessions - past the sample floors,
/// the ratios and the absolute deltas.
pub fn compare_variants(input: CompareInput) -> Comparison {
    let CompareInput {
        flag_key,
        mut variants,
        provider_name,
        service_id,
        service_name,
        sensitivity_multiplier,
    } = input;
    let sensitivity = if sensitivity_multiplier.is_finite() && sensitivity_multiplier > 1.0 {
        sensitivity_multiplier
    } else {
        1.0
    };
    let flag_key = sanitize_str(&flag_key, MAX_FEATURE_FLAG_KEY_LENGTH)
        .unwrap_or_else(|| "unknown-flag".to_owned());
    // The busiest first, then by name.
    variants.sort_by(|a, b| {
        b.volume()
            .cmp(&a.volume())
            .then_with(|| compare_ascii(&a.variant, &b.variant))
    });
    let provider_name = provider_name.or_else(|| {
        variants
            .iter()
            .find_map(|variant| variant.provider_name.clone())
    });
    let eligible: Vec<VariantMetrics> = variants
        .iter()
        .filter(|v| v.is_eligible())
        .cloned()
        .collect();
    let mut comparison = Comparison {
        flag_key,
        provider_name,
        service_id,
        service_name,
        verdict: Verdict::InsufficientData,
        baseline_variant: None,
        variants,
        regressions: Vec::new(),
        explanation: String::new(),
    };
    let flag = comparison.flag_key.clone();

    if eligible.len() < 2 {
        let observed = comparison.variants.len();
        comparison.explanation = match observed < 2 {
            true => format!(
                "Feature flag \"{flag}\" has only {observed} observed variant{}; at least 2 variants with >= {MIN_SPANS_PER_VARIANT} spans (or >= {MIN_RUM_SESSIONS_PER_VARIANT} RUM sessions) are required for cohort comparison.",
                if observed == 1 { "" } else { "s" },
            ),
            false => format!(
                "Feature flag \"{flag}\" has fewer than 2 variants meeting the minimum sample floor (>= {MIN_SPANS_PER_VARIANT} spans or >= {MIN_RUM_SESSIONS_PER_VARIANT} RUM sessions per variant)."
            ),
        };
        return comparison;
    }
    let Some(baseline) = select_baseline(&eligible).cloned() else {
        comparison.explanation =
            format!("Feature flag \"{flag}\" has no eligible baseline cohort.");
        return comparison;
    };
    let base_name = sanitize_str(&baseline.variant, MAX_FEATURE_FLAG_VARIANT_LENGTH)
        .unwrap_or_else(|| baseline.variant.clone());
    let baseline_has_spans = baseline.span_count >= MIN_SPANS_PER_VARIANT;

    let mut regressions = Vec::new();
    for candidate in eligible.iter().filter(|v| v.variant != baseline.variant) {
        let mut found = Vec::new();
        if baseline_has_spans && candidate.span_count >= MIN_SPANS_PER_VARIANT {
            found.extend(span_signals(candidate, &baseline, sensitivity));
        }
        found.extend(rum_signal(candidate, &baseline, sensitivity));
        if found.is_empty() {
            continue;
        }
        let suspect_name = sanitize_str(&candidate.variant, MAX_FEATURE_FLAG_VARIANT_LENGTH)
            .unwrap_or_else(|| candidate.variant.clone());
        let severity: f64 = found.iter().map(|(_, _, score)| score).sum();
        let (signals, reasons): (Vec<&'static str>, Vec<String>) = found
            .into_iter()
            .map(|(signal, reason, _)| (signal, reason))
            .unzip();
        let summary = format!(
            "Feature flag \"{flag}\" variant \"{suspect_name}\" regressed vs baseline \"{base_name}\": {}.",
            reasons.join("; ")
        );
        let p99_baseline = baseline.p99_latency_ms.max(0.0);
        let p99_suspect = candidate.p99_latency_ms.max(0.0);
        regressions.push(Regression {
            suspect_variant: candidate.variant.clone(),
            baseline_variant: baseline.variant.clone(),
            signals,
            reasons,
            summary,
            error_rate_baseline: round_to(baseline.error_rate(), 6),
            error_rate_suspect: round_to(candidate.error_rate(), 6),
            p99_baseline_ms: round_to(p99_baseline, 2),
            p99_suspect_ms: round_to(p99_suspect, 2),
            p99_ratio: (p99_baseline > 0.0).then(|| round_to(p99_suspect / p99_baseline, 2)),
            p99_delta_ms: round_to(p99_suspect - p99_baseline, 2),
            exception_rate_baseline: round_to(baseline.exception_rate(), 6),
            exception_rate_suspect: round_to(candidate.exception_rate(), 6),
            rum_error_rate_baseline: baseline.rum_error_rate().map(|rate| round_to(rate, 6)),
            rum_error_rate_suspect: candidate.rum_error_rate().map(|rate| round_to(rate, 6)),
            severity_score: round_to(severity, 2),
            suspect_metrics: candidate.clone(),
            baseline_metrics: baseline.clone(),
        });
    }
    regressions.sort_by(|a, b| {
        b.severity_score
            .partial_cmp(&a.severity_score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| compare_ascii(&a.suspect_variant, &b.suspect_variant))
    });
    comparison.baseline_variant = Some(baseline.variant.clone());
    if regressions.is_empty() {
        comparison.verdict = Verdict::Healthy;
        comparison.explanation = format!(
            "Feature flag \"{flag}\" shows no statistically significant regression across {} eligible variants compared against baseline \"{base_name}\".",
            eligible.len()
        );
        return comparison;
    }
    comparison.verdict = Verdict::Regression;
    comparison.explanation = regressions
        .iter()
        .map(|regression| regression.summary.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    comparison.regressions = regressions;
    comparison
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cohort(variant: &str, spans: u64, errors: u64, p99: f64, exceptions: u64) -> VariantMetrics {
        VariantMetrics {
            variant: variant.to_owned(),
            span_count: spans,
            error_span_count: errors,
            p99_latency_ms: p99,
            exception_count: exceptions,
            ..VariantMetrics::default()
        }
    }

    fn flags(evaluations: &[Evaluation]) -> Vec<(String, String, Option<String>)> {
        evaluations
            .iter()
            .map(|e| {
                (
                    e.flag_key.clone(),
                    e.variant.clone(),
                    e.provider_name.clone(),
                )
            })
            .collect()
    }

    fn one(flag: &str, variant: &str, provider: Option<&str>) -> (String, String, Option<String>) {
        (
            flag.to_owned(),
            variant.to_owned(),
            provider.map(ToOwned::to_owned),
        )
    }

    #[test]
    fn a_flag_is_read_from_each_shape_of_attributes_a_record_carries() {
        // OpenTelemetry's one flag, its result variant before its variant.
        let otel = json!({
            "feature_flag.key": "checkout-v2",
            "feature_flag.variant": "old",
            "feature_flag.result.variant": "on",
            "feature_flag.provider.name": "LaunchDarkly",
        });
        assert_eq!(
            flags(&evaluations_in_attributes(&otel)),
            vec![one("checkout-v2", "on", Some("LaunchDarkly"))]
        );
        // `feature_flags.<key>` attributes and a JSON `feature_flags` map, each pair once.
        let many = json!({
            "feature_flags.dark-mode": "true",
            "feature_flags": "{\"dark-mode\":\"true\",\"beta\":false,\"bucket\":3}",
            "feature_flag.provider_name": "flagd",
        });
        assert_eq!(
            flags(&evaluations_in_attributes(&many)),
            vec![
                one("dark-mode", "true", Some("flagd")),
                one("beta", "false", Some("flagd")),
                one("bucket", "3", Some("flagd")),
            ]
        );
        // An OTLP `KeyValue` list, as its JSON text.
        let otlp = json!(
            "[{\"key\":\"feature_flag.key\",\"value\":{\"stringValue\":\"search\"}},{\"key\":\"feature_flag.result.value\",\"value\":{\"boolValue\":true}}]"
        );
        assert_eq!(
            flags(&evaluations_in_attributes(&otlp)),
            vec![one("search", "true", None)]
        );
        // A nested object, its values cleaned to one line.
        let nested = json!({ "feature_flag": { "key": " pricing\n", "variant": { "stringValue": "b\tc" } } });
        assert_eq!(
            flags(&evaluations_in_attributes(&nested)),
            vec![one("pricing", "b c", None)]
        );
        // A key with no variant, and nothing at all, are no evaluation.
        assert!(evaluations_in_attributes(&json!({ "feature_flag.key": "x" })).is_empty());
        assert!(evaluations_in_attributes(&json!("not json")).is_empty());
        assert!(evaluations_in_attributes(&Value::Null).is_empty());
    }

    #[test]
    fn a_span_event_is_an_evaluation_with_the_spans_provider() {
        let events = json!(
            "[{\"name\":\"exception\",\"attributes\":{}},{\"name\":\" Feature_Flag.Evaluation \",\"attributes\":{\"feature_flag.key\":\"checkout-v2\",\"feature_flag.result.variant\":\"on\"}}]"
        );
        let attributes = json!({ "feature_flag.provider.name": "Unleash" });
        assert_eq!(
            flags(&evaluations_in_span(&attributes, &events)),
            vec![one("checkout-v2", "on", Some("Unleash"))]
        );
        // The same pair on the span and in its event is one evaluation.
        let both = json!({ "feature_flag.key": "checkout-v2", "feature_flag.variant": "on" });
        assert_eq!(evaluations_in_span(&both, &events).len(), 1);
    }

    #[test]
    fn a_record_holds_at_most_thirty_two_flags() {
        let many: Map<String, Value> = (0..40)
            .map(|n| (format!("feature_flags.flag-{n:02}"), json!("on")))
            .collect();
        assert_eq!(evaluations_in_attributes(&Value::Object(many)).len(), 32);
    }

    #[test]
    fn figures_are_written_as_node_writes_them() {
        assert_eq!(format_rate_percent(0.0), "0%");
        assert_eq!(format_rate_percent(0.005), "0.5%");
        assert_eq!(format_rate_percent(0.00001), "0%");
        assert_eq!(format_rate_percent(0.25), "25%");
        assert_eq!(format_rate_percent(0.1234), "12.3%");
        assert_eq!(format_latency_ms(120.4), "120\u{a0}ms");
        assert_eq!(format_latency_ms(1500.0), "1.5\u{a0}s");
        assert_eq!(format_latency_ms(2000.0), "2\u{a0}s");
        assert_eq!(format_ratio(2.0), "2x");
        assert_eq!(format_ratio(2.54), "2.5x");
        assert_eq!(format_ratio(12.34), "12.3x");
        assert_eq!(latency_percentile_ms(&[], 0.99), 0.0);
        let sorted: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(latency_percentile_ms(&sorted, 0.99), 99.0);
        assert_eq!(latency_percentile_ms(&sorted, 0.5), 50.0);
    }

    #[test]
    fn a_control_name_is_the_baseline_else_the_busiest_healthy_cohort() {
        let named = [cohort("on", 500, 1, 10.0, 0), cohort("off", 60, 0, 10.0, 0)];
        assert_eq!(
            select_baseline(&named).map(|v| v.variant.as_str()),
            Some("off")
        );
        let unnamed = [
            cohort("blue", 100, 50, 10.0, 0),
            cohort("green", 80, 0, 10.0, 0),
            cohort("red", 90, 1, 10.0, 0),
        ];
        assert_eq!(
            select_baseline(&unnamed).map(|v| v.variant.as_str()),
            Some("red")
        );
        assert_eq!(select_baseline(&[cohort("on", 49, 0, 1.0, 0)]), None);
    }

    #[test]
    fn a_variant_that_fails_more_often_and_slower_is_a_regression() {
        let comparison = compare_variants(CompareInput {
            flag_key: "checkout-v2".to_owned(),
            variants: vec![
                cohort("off", 200, 2, 100.0, 0),
                cohort("on", 100, 20, 400.0, 30),
            ],
            service_id: Some("svc".to_owned()),
            ..CompareInput::default()
        });
        assert_eq!(comparison.verdict, Verdict::Regression);
        assert_eq!(comparison.baseline_variant.as_deref(), Some("off"));
        let regression = &comparison.regressions[..];
        assert_eq!(regression.len(), 1);
        assert_eq!(
            regression[0].signals,
            vec!["error_rate", "p99_latency", "exception_rate"]
        );
        assert_eq!(
            regression[0].reasons,
            vec![
                "span error rate 1% -> 20% (+19 pp, 20x, 20/100 spans)".to_owned(),
                "p99 latency 100\u{a0}ms -> 400\u{a0}ms (+300\u{a0}ms, 4x)".to_owned(),
                "exception rate 0% -> 30% (+30 pp, 30 exceptions)".to_owned(),
            ]
        );
        // 50 + 38, 30 + 40, 45 + 45.
        assert_eq!(regression[0].severity_score, 248.0);
        assert_eq!(
            comparison.explanation,
            "Feature flag \"checkout-v2\" variant \"on\" regressed vs baseline \"off\": span error rate 1% -> 20% (+19 pp, 20x, 20/100 spans); p99 latency 100\u{a0}ms -> 400\u{a0}ms (+300\u{a0}ms, 4x); exception rate 0% -> 30% (+30 pp, 30 exceptions)."
        );
    }

    #[test]
    fn a_flag_without_two_cohorts_to_compare_cannot_be_judged() {
        let alone = compare_variants(CompareInput {
            flag_key: "solo".to_owned(),
            variants: vec![cohort("on", 500, 0, 1.0, 0)],
            ..CompareInput::default()
        });
        assert_eq!(alone.verdict, Verdict::InsufficientData);
        assert_eq!(
            alone.explanation,
            "Feature flag \"solo\" has only 1 observed variant; at least 2 variants with >= 50 spans (or >= 20 RUM sessions) are required for cohort comparison."
        );
        let small = compare_variants(CompareInput {
            flag_key: "small".to_owned(),
            variants: vec![cohort("on", 500, 0, 1.0, 0), cohort("off", 10, 0, 1.0, 0)],
            ..CompareInput::default()
        });
        assert_eq!(small.verdict, Verdict::InsufficientData);
        assert!(small
            .explanation
            .contains("fewer than 2 variants meeting the minimum sample floor"));
        let healthy = compare_variants(CompareInput {
            flag_key: "calm".to_owned(),
            variants: vec![
                cohort("on", 500, 1, 10.0, 0),
                cohort("off", 400, 1, 10.0, 0),
            ],
            ..CompareInput::default()
        });
        assert_eq!(healthy.verdict, Verdict::Healthy);
        assert_eq!(
            healthy.explanation,
            "Feature flag \"calm\" shows no statistically significant regression across 2 eligible variants compared against baseline \"off\"."
        );
    }

    #[test]
    fn rum_sessions_with_errors_are_a_regression_of_their_own() {
        let rum = |variant: &str, sessions: u64, errored: u64| VariantMetrics {
            variant: variant.to_owned(),
            rum_session_count: Some(sessions),
            rum_error_session_count: Some(errored),
            ..VariantMetrics::default()
        };
        let comparison = compare_variants(CompareInput {
            flag_key: "new-nav".to_owned(),
            variants: vec![rum("control", 100, 2), rum("treatment", 50, 10)],
            ..CompareInput::default()
        });
        assert_eq!(comparison.verdict, Verdict::Regression);
        assert_eq!(
            comparison.regressions[0].reasons,
            vec!["RUM error session rate 2% -> 20% (+18 pp, 10x, 10/50 sessions)".to_owned()]
        );
        assert_eq!(comparison.regressions[0].severity_score, 53.0);
    }
}

#[cfg(test)]
#[path = "attributes_tests.rs"]
mod coverage_tests;
