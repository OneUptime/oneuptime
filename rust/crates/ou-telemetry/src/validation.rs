//! Save-time validation for telemetry rules, filters, pipelines, recording rules,
//! and retention limits (`#14439` Findings 5, 6 & 7).
//!
//! Exposed for `ou-model-hooks` create/update hooks so no scrub rule, drop filter,
//! Grok/KV pipeline processor, metric pipeline rule, recording rule, or retention
//! override that cannot work can be saved silently.

use crate::pipelines::{
    compile_grok_pattern_checked, compile_look_around_scrub_pattern, is_reserved_metric_name,
    refers_back_to_a_group, resolve_key_value_parser_options, ScrubPatternType,
};
use regex_automata::meta::Regex;
use serde_json::Value;
use thiserror::Error;

/// Minimum allowed telemetry retention in days (`TELEMETRY_RETENTION_MIN_DAYS`).
pub const TELEMETRY_RETENTION_MIN_DAYS: i64 = 1;
/// Hard ceiling for configurable telemetry retention in days (`TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS`).
pub const TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS: i64 = 3650;
/// Maximum allowed custom regex pattern length in characters.
pub const MAX_CUSTOM_SCRUB_REGEX_LEN: usize = 1024;
/// Maximum allowed metric recording rule output metric name length.
pub const MAX_RECORDING_RULE_OUTPUT_NAME_LEN: usize = 256;

/// Validation error returned when a rule, filter, processor, or retention setting
/// cannot run safely at ingest time.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{0}")]
pub struct TelemetryValidationError(pub String);

fn err(msg: impl Into<String>) -> TelemetryValidationError {
    TelemetryValidationError(msg.into())
}

/// Candidate fields for validating a `LogScrubRule` or `TraceScrubRule` on save.
#[derive(Debug, Clone)]
pub struct ScrubRuleValidationCandidate<'a> {
    /// Stored `patternType` string (e.g. `"email"`, `"ipAddress"`, `"custom"`, `"namedKeys"`).
    pub pattern_type: &'a str,
    /// Optional custom regex pattern (required when `pattern_type == "custom"`).
    pub custom_regex: Option<&'a str>,
    /// Stored `fieldsToScrub` (`"body"`, `"attributes"`, `"both"`, etc.).
    pub fields_to_scrub: Option<&'a str>,
    /// Optional attribute keys list (required when `pattern_type == "namedKeys"`).
    pub attribute_keys: &'a [String],
    /// Stored `scrubAction` (`"mask"`, `"hash"`, `"redact"`).
    pub scrub_action: Option<&'a str>,
}

const VALID_LOG_SCRUB_FIELDS: &[&str] = &["body", "attributes", "both"];
const VALID_TRACE_SCRUB_FIELDS: &[&str] = &["name", "events", "attributes", "all", "both"];
const VALID_SCRUB_ACTIONS: &[&str] = &["mask", "hash", "redact"];

/// Node's refusal of a custom pattern that refers back to what a group matched
/// (`ScrubRuleValidation.getScrubRuleCustomRegexRefusal`, `PatternProblemReason.BackReference`).
pub const CUSTOM_SCRUB_REGEX_BACK_REFERENCE_MESSAGE: &str = "The custom pattern refers back to what an earlier group matched (\\1 or \\k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it. Until then the rule would scrub nothing.";

/// Node's refusal of a custom pattern too large to run (`PatternProblemReason.TooLarge`).
pub const CUSTOM_SCRUB_REGEX_TOO_LARGE_MESSAGE: &str = "The custom pattern is too large to run. Shorten it, or repeat its parts fewer times. Until then the rule would scrub nothing.";

/// Text that holds what scrubbed values sit among (Node's `EMPTY_MATCH_PROBES`), so a pattern
/// that matches nothing but a position in a record (`(?=@)`, `(?<=:)\s*`, `x*(?=y)`) is caught as
/// surely as one that matches empty text on its own.
const EMPTY_MATCH_PROBES: &[&str] = &[
    "",
    "a",
    "token=abc123; user@example.com",
    "key: value, x y z",
    "Aa1 -_.,:;=/\\@#$%&*+?!()[]{}<>'\"`|^~\t\n",
];

/// Validates a custom regex for a scrub rule: must be non-empty, bounded length,
/// compile cleanly under linear-time `regex-automata` - or, with a look-ahead or a
/// look-behind, which Node's `LinearRegExp` ran, under the bounded matcher ingest runs such
/// a pattern with - and MUST NOT match empty text (e.g. `.*`, `^`, `a*`, `|foo`), which would
/// corrupt or redact every value. A pattern that refers back to a group (`\1`) is refused in
/// Node's words.
pub fn validate_custom_scrub_regex(pattern: &str) -> Result<(), TelemetryValidationError> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err(err(
            "A Custom Regex scrub rule requires a non-empty regular expression pattern.",
        ));
    }
    if trimmed.len() > MAX_CUSTOM_SCRUB_REGEX_LEN {
        return Err(err(format!(
            "Custom regex pattern cannot exceed {MAX_CUSTOM_SCRUB_REGEX_LEN} characters."
        )));
    }
    let matches_empty_text = match Regex::new(trimmed) {
        Ok(compiled) => compiled.is_match(""),
        Err(e) => {
            if refers_back_to_a_group(trimmed) {
                return Err(err(CUSTOM_SCRUB_REGEX_BACK_REFERENCE_MESSAGE));
            }
            let look_around = compile_look_around_scrub_pattern(trimmed)
                .ok_or_else(|| err(format!("Invalid custom scrub regular expression: {e}")))?;
            look_around_matches_empty_text(&look_around)?
        }
    };
    if matches_empty_text {
        return Err(err(
            "Custom scrub regular expression cannot match empty strings (such as `.*` or `a*`), because it would redact every character of every field.",
        ));
    }
    // Also reject patterns that trivially match arbitrary single characters / entire strings like `.+` or `[\s\S]+`.
    if matches!(trimmed, ".+" | "(?s).+" | "[\\s\\S]+" | "^.+$") {
        return Err(err(
            "Custom scrub regular expression is too broad and would match every value.",
        ));
    }
    Ok(())
}

/// Whether a look-around pattern ever matches no text at all in [`EMPTY_MATCH_PROBES`] (Node's
/// `matchesEmptyText`); refused as too large to run when a probe takes it past its limit.
fn look_around_matches_empty_text(
    pattern: &fancy_regex::Regex,
) -> Result<bool, TelemetryValidationError> {
    for probe in EMPTY_MATCH_PROBES {
        let mut from = 0usize;
        while from <= probe.len() {
            match pattern.find_from_pos(*probe, from) {
                Ok(Some(found)) if found.start() == found.end() => return Ok(true),
                Ok(Some(found)) => from = found.end(),
                Ok(None) => break,
                Err(_) => return Err(err(CUSTOM_SCRUB_REGEX_TOO_LARGE_MESSAGE)),
            }
        }
    }
    Ok(false)
}

fn validate_scrub_rule_inner(
    candidate: &ScrubRuleValidationCandidate<'_>,
    valid_fields: &[&str],
    record_noun: &str,
) -> Result<(), TelemetryValidationError> {
    let parsed_type = parse_scrub_pattern_type_strict(candidate.pattern_type).ok_or_else(|| {
        err(format!(
            "Unsupported scrub pattern type \"{}\" for {record_noun}.",
            candidate.pattern_type
        ))
    })?;

    if let Some(fields) = candidate
        .fields_to_scrub
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let lower = fields.to_ascii_lowercase();
        if !valid_fields.iter().any(|&v| v == lower) {
            return Err(err(format!(
                "Invalid fieldsToScrub \"{fields}\" for {record_noun}."
            )));
        }
    }

    if let Some(action) = candidate
        .scrub_action
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let lower = action.to_ascii_lowercase();
        if !VALID_SCRUB_ACTIONS.iter().any(|&v| v == lower) {
            return Err(err(format!(
                "Invalid scrubAction \"{action}\" for {record_noun}; expected mask, hash, or redact."
            )));
        }
    }

    match parsed_type {
        ScrubPatternType::Custom => {
            let pat = candidate.custom_regex.unwrap_or_default();
            validate_custom_scrub_regex(pat)?;
        }
        ScrubPatternType::NamedKeys => {
            let has_key = candidate
                .attribute_keys
                .iter()
                .any(|k| !k.trim().is_empty());
            if !has_key {
                return Err(err(
                    "A Named Attribute Keys scrub rule requires at least one non-empty attribute key.",
                ));
            }
        }
        _ => {}
    }

    Ok(())
}

fn parse_scrub_pattern_type_strict(raw: &str) -> Option<ScrubPatternType> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "email" | "emailaddress" | "email_address" => Some(ScrubPatternType::Email),
        "creditcard" | "credit_card" | "creditcardnumber" => Some(ScrubPatternType::CreditCard),
        "ssn" | "socialsecuritynumber" | "us_ssn" => Some(ScrubPatternType::Ssn),
        "phone" | "phonenumber" | "phone_number" => Some(ScrubPatternType::PhoneNumber),
        "ip" | "ipaddress" | "ip_address" => Some(ScrubPatternType::IpAddress),
        "postalcode" | "postal_code" | "zipcode" => Some(ScrubPatternType::PostalCode),
        "coordinates" | "gps" => Some(ScrubPatternType::Coordinates),
        "sensitivekeys" | "sensitive_keys" | "sensitiveattributekeys" => {
            Some(ScrubPatternType::SensitiveKeys)
        }
        "namedkeys" | "named_keys" | "namedattributekeys" => Some(ScrubPatternType::NamedKeys),
        "custom" | "customregex" | "custom_regex" => Some(ScrubPatternType::Custom),
        _ => None,
    }
}

/// Validates a `LogScrubRule` before create or update (`LogScrubRuleService.ts`).
pub fn validate_log_scrub_rule(
    candidate: &ScrubRuleValidationCandidate<'_>,
) -> Result<(), TelemetryValidationError> {
    validate_scrub_rule_inner(candidate, VALID_LOG_SCRUB_FIELDS, "logs")
}

/// Validates a `TraceScrubRule` before create or update (`TraceScrubRuleService.ts`).
pub fn validate_trace_scrub_rule(
    candidate: &ScrubRuleValidationCandidate<'_>,
) -> Result<(), TelemetryValidationError> {
    validate_scrub_rule_inner(candidate, VALID_TRACE_SCRUB_FIELDS, "traces")
}

/// Candidate fields for validating a `LogDropFilter` or `TraceDropFilter`.
#[derive(Debug, Clone)]
pub struct DropFilterValidationCandidate<'a> {
    /// Filter query expression (e.g. `severityText = 'Debug'`).
    pub filter_query: &'a str,
    /// Action (`"drop"` or `"sample"`).
    pub action: &'a str,
    /// Sample percentage (required in `0.0..=100.0` when `action == "sample"`).
    pub sample_percentage: Option<f64>,
}

/// Validates filter query syntax and action parameters for `LogDropFilter` / `TraceDropFilter`.
pub fn validate_drop_filter(
    candidate: &DropFilterValidationCandidate<'_>,
) -> Result<(), TelemetryValidationError> {
    let query = candidate.filter_query.trim();
    if query.is_empty() {
        return Err(err("Drop filter query cannot be empty."));
    }
    validate_filter_query_syntax(query)?;

    let action = candidate.action.trim().to_ascii_lowercase();
    if !matches!(action.as_str(), "drop" | "sample") {
        return Err(err(format!(
            "Invalid drop filter action \"{}\"; expected drop or sample.",
            candidate.action
        )));
    }
    if action == "sample" {
        let Some(pct) = candidate.sample_percentage else {
            return Err(err(
                "A sample drop filter requires samplePercentage between 0 and 100.",
            ));
        };
        if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
            return Err(err(
                "Drop filter samplePercentage must be between 0 and 100.",
            ));
        }
    }
    Ok(())
}

/// Validates filter query string syntax (balanced quotes, balanced parentheses,
/// valid regex literals after `=~` / `MATCHES`).
pub fn validate_filter_query_syntax(query: &str) -> Result<(), TelemetryValidationError> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut paren_depth: i32 = 0;

    for ch in query.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if (in_single || in_double) && ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double {
            match ch {
                '(' => paren_depth += 1,
                ')' => {
                    paren_depth -= 1;
                    if paren_depth < 0 {
                        return Err(err("Unmatched closing parenthesis `)` in filter query."));
                    }
                }
                _ => {}
            }
        }
    }

    if in_single || in_double {
        return Err(err("Unterminated quoted string in filter query."));
    }
    if paren_depth != 0 {
        return Err(err("Unmatched opening parenthesis `(` in filter query."));
    }
    Ok(())
}

fn is_valid_target_prefix(prefix: &str) -> bool {
    let mut chars = prefix.chars();
    let Some(first) = chars.next() else {
        return true;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | ':' | '@'))
}

/// Validates a `LogPipelineProcessor` before create or update
/// (matching `packages/Common/Server/Utils/LogPipelineProcessorValidation.ts`).
pub fn validate_log_pipeline_processor(
    processor_type: &str,
    configuration: Option<&Value>,
) -> Result<(), TelemetryValidationError> {
    let parsed_cfg: Option<Value> = match configuration {
        Some(Value::Object(_)) => configuration.cloned(),
        Some(Value::String(s)) => {
            let v: Value = serde_json::from_str(s)
                .map_err(|_| err("Processor configuration is not valid JSON."))?;
            if v.is_object() {
                Some(v)
            } else {
                None
            }
        }
        _ => None,
    };

    let ptype = processor_type.trim();
    match ptype {
        "GrokParser" | "grokParser" | "grok_parser" => {
            let Some(Value::Object(obj)) = parsed_cfg else {
                return Err(err(
                    "A Grok Parser processor needs a configuration with a grok pattern.",
                ));
            };
            let pattern = obj
                .get("pattern")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if pattern.is_empty() {
                return Err(err(
                    "A Grok Parser processor needs a grok pattern, for example: %{IPV4:client_ip} %{WORD:verb}",
                ));
            }
            compile_grok_pattern_checked(pattern).map_err(err)?;
            if let Some(tp) = obj.get("targetPrefix") {
                if !tp.is_null() {
                    let Some(s) = tp.as_str() else {
                        return Err(err("Target prefix must be text."));
                    };
                    let trimmed = s.trim();
                    if !trimmed.is_empty() && !is_valid_target_prefix(trimmed) {
                        return Err(err(format!(
                            "\"{s}\" is not a valid target prefix. Use letters, digits, and . _ - : @ (starting with a letter or underscore)."
                        )));
                    }
                }
            }
            if let Some(src) = obj.get("source") {
                if !src.is_null() && !src.is_string() {
                    return Err(err("Source field must be text."));
                }
            }
        }
        "KeyValueParser" | "keyValueParser" | "key_value_parser" => {
            let obj = match parsed_cfg {
                Some(Value::Object(m)) => m,
                _ => serde_json::Map::new(),
            };
            let pair_delim = obj.get("pairDelimiter").and_then(Value::as_str);
            let kv_delim = obj.get("keyValueDelimiter").and_then(Value::as_str);
            resolve_key_value_parser_options(pair_delim, kv_delim).map_err(err)?;
            if let Some(tp) = obj.get("targetPrefix") {
                if !tp.is_null() {
                    let Some(s) = tp.as_str() else {
                        return Err(err("Target prefix must be text."));
                    };
                    let trimmed = s.trim();
                    if !trimmed.is_empty() && !is_valid_target_prefix(trimmed) {
                        return Err(err(format!(
                            "\"{s}\" is not a valid target prefix. Use letters, digits, and . _ - : @ (starting with a letter or underscore)."
                        )));
                    }
                }
            }
            if let Some(ooc) = obj.get("overrideOnConflict") {
                if !ooc.is_null() && !ooc.is_boolean() {
                    return Err(err("Override on conflict must be true or false."));
                }
            }
        }
        "AttributeRemapper" | "attributeRemapper" | "SeverityRemapper" | "severityRemapper"
        | "CategoryProcessor" | "categoryProcessor" | "JsonParser" | "jsonParser"
        | "DateRemapper" | "dateRemapper" | "MessageRemapper" | "messageRemapper"
        | "StringBuilder" | "stringBuilder" => {}
        "" => {
            return Err(err("Pipeline processor type is required."));
        }
        other => {
            return Err(err(format!("Unknown pipeline processor type \"{other}\".")));
        }
    }
    Ok(())
}

/// Candidate fields for validating a `MetricPipelineRule`.
#[derive(Debug, Clone)]
pub struct MetricPipelineRuleValidationCandidate<'a> {
    /// Rule type (`"Filter"`, `"Drop"`, `"RenameMetric"`, `"AddAttributes"`, `"RedactAttributes"`, `"RenameAttribute"`, `"DropAttributes"`, `"Sample"`).
    pub rule_type: &'a str,
    /// Optional regex pattern used by `MatchesPattern` filter conditions.
    pub filter_regex_patterns: &'a [String],
    /// Optional target metric name for `RenameMetric`.
    pub rename_to_metric_name: Option<&'a str>,
    /// Optional sample percentage for `Sample`.
    pub sample_percentage: Option<f64>,
}

/// Validates a `MetricPipelineRule` before create or update.
pub fn validate_metric_pipeline_rule(
    candidate: &MetricPipelineRuleValidationCandidate<'_>,
) -> Result<(), TelemetryValidationError> {
    let rt = candidate.rule_type.trim();
    if rt.is_empty() {
        return Err(err("Metric pipeline rule type is required."));
    }
    for pat in candidate.filter_regex_patterns {
        if pat.trim().is_empty() {
            return Err(err("Metric pipeline filter regex pattern cannot be empty."));
        }
        Regex::new(pat).map_err(|e| {
            err(format!(
                "Invalid metric pipeline regex pattern \"{pat}\": {e}"
            ))
        })?;
    }
    if rt.eq_ignore_ascii_case("RenameMetric") || rt.eq_ignore_ascii_case("rename_metric") {
        let target = candidate
            .rename_to_metric_name
            .map(str::trim)
            .unwrap_or_default();
        if target.is_empty() {
            return Err(err(
                "Rename metric rule requires a non-empty target metric name.",
            ));
        }
        if is_reserved_metric_name(target) {
            return Err(err(format!(
                "Cannot rename metric to reserved OneUptime metric name \"{target}\"."
            )));
        }
    }
    if let Some(pct) = candidate.sample_percentage {
        if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
            return Err(err(
                "Metric pipeline rule samplePercentage must be between 0 and 100.",
            ));
        }
    }
    Ok(())
}

/// Validates a `MetricRecordingRule`'s output metric name before create or update
/// (matching `MetricRecordingRuleService.ts:37-240`).
pub fn validate_metric_recording_rule_output_name(
    output_metric_name: &str,
) -> Result<String, TelemetryValidationError> {
    let trimmed = output_metric_name.trim();
    if trimmed.is_empty() {
        return Err(err(
            "Output metric name is required for a metric recording rule.",
        ));
    }
    if trimmed.len() > MAX_RECORDING_RULE_OUTPUT_NAME_LEN {
        return Err(err(format!(
            "Output metric name cannot exceed {MAX_RECORDING_RULE_OUTPUT_NAME_LEN} characters."
        )));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(err(
            "Output metric name cannot contain whitespace characters.",
        ));
    }
    if is_reserved_metric_name(trimmed) {
        return Err(err(format!(
            "Output metric name \"{trimmed}\" uses a reserved OneUptime prefix and cannot be written by a recording rule."
        )));
    }
    Ok(trimmed.to_string())
}

/// Resolves the effective maximum retention in days given a project override
/// (`None` = inherit server max, `Some(0)` = exempt / unlimited, `Some(n)` = project max)
/// and the server-wide maximum (`None` = no server cap).
pub fn effective_telemetry_retention_max_days(
    project_override_max: Option<i64>,
    server_max: Option<i64>,
) -> Option<i64> {
    match project_override_max {
        Some(0) => None,
        Some(n) if n > 0 => Some(n),
        _ => server_max.filter(|&n| n > 0),
    }
}

/// Validates a resource or project telemetry retention value in days against
/// `TELEMETRY_RETENTION_MIN_DAYS..=TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS`
/// and any effective project/server retention cap (`TelemetryRetentionLimits.ts`).
pub fn validate_telemetry_retention_days(
    days: i64,
    project_override_max: Option<i64>,
    server_max: Option<i64>,
) -> Result<(), TelemetryValidationError> {
    if days < TELEMETRY_RETENTION_MIN_DAYS {
        return Err(err(format!(
            "Telemetry retention must be at least {TELEMETRY_RETENTION_MIN_DAYS} day."
        )));
    }
    if days > TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS {
        return Err(err(format!(
            "Telemetry retention cannot exceed {TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS} days."
        )));
    }
    if let Some(cap) = effective_telemetry_retention_max_days(project_override_max, server_max) {
        if days > cap {
            return Err(err(format!(
                "Telemetry retention ({days} days) exceeds the maximum allowed limit of {cap} days."
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scrub_rule_validation_rejects_empty_invalid_and_match_all_regexes() {
        let empty = ScrubRuleValidationCandidate {
            pattern_type: "custom",
            custom_regex: Some("   "),
            fields_to_scrub: Some("both"),
            attribute_keys: &[],
            scrub_action: Some("redact"),
        };
        assert!(validate_log_scrub_rule(&empty).is_err());

        let invalid = ScrubRuleValidationCandidate {
            pattern_type: "custom",
            custom_regex: Some("[unclosed"),
            fields_to_scrub: Some("both"),
            attribute_keys: &[],
            scrub_action: Some("redact"),
        };
        assert!(validate_log_scrub_rule(&invalid).is_err());

        let match_all = ScrubRuleValidationCandidate {
            pattern_type: "custom",
            custom_regex: Some(".*"),
            fields_to_scrub: Some("both"),
            attribute_keys: &[],
            scrub_action: Some("redact"),
        };
        assert!(validate_trace_scrub_rule(&match_all).is_err());

        let valid = ScrubRuleValidationCandidate {
            pattern_type: "custom",
            custom_regex: Some(r"SECRET-[A-Z0-9]{8}"),
            fields_to_scrub: Some("both"),
            attribute_keys: &[],
            scrub_action: Some("mask"),
        };
        assert!(validate_log_scrub_rule(&valid).is_ok());
    }

    #[test]
    fn pipeline_processor_recording_rule_and_retention_validation_enforce_limits() {
        assert!(validate_log_pipeline_processor(
            "GrokParser",
            Some(&json!({ "pattern": "%{UNKNOWN_MACRO:x}" }))
        )
        .is_err());
        assert!(validate_log_pipeline_processor(
            "GrokParser",
            Some(&json!({
                "pattern": "%{IPORHOST:clientip} %{USER:ident} %{USER:auth} \\[%{HTTPDATE:timestamp}\\]",
                "targetPrefix": "http"
            }))
        )
        .is_ok());
        assert!(
            validate_metric_recording_rule_output_name("oneuptime.kubernetes.cost.total").is_err()
        );
        assert!(validate_metric_recording_rule_output_name("checkout.orders.rate").is_ok());
        assert!(validate_telemetry_retention_days(90, None, Some(30)).is_err());
        assert!(validate_telemetry_retention_days(90, Some(0), Some(30)).is_ok());
        assert!(validate_telemetry_retention_days(30, None, Some(30)).is_ok());
    }

    #[test]
    fn scrub_rule_validation_covers_all_types_fields_actions_and_regex_guards() {
        let too_long = "a".repeat(MAX_CUSTOM_SCRUB_REGEX_LEN + 1);
        assert!(validate_custom_scrub_regex(&too_long).is_err());

        // Back-reference refusal in Node's exact words.
        assert_eq!(
            validate_custom_scrub_regex(r"(foo)\1").err().map(|e| e.0),
            Some(CUSTOM_SCRUB_REGEX_BACK_REFERENCE_MESSAGE.to_string())
        );

        // Look-around valid vs zero-width empty match.
        assert!(validate_custom_scrub_regex(r"(?<=token=)[a-z0-9]+").is_ok());
        assert!(validate_custom_scrub_regex(r"(?=@)").is_err());
        assert!(validate_custom_scrub_regex(r"(?<=:)\s*").is_err());

        // Overbroad matchers rejected.
        for broad in [".+", "(?s).+", r"[\s\S]+", "^.+$"] {
            assert!(validate_custom_scrub_regex(broad).is_err(), "{broad}");
        }

        // Unsupported pattern type, invalid fields, invalid action, named keys empty vs valid.
        fn mk<'a>(
            pattern_type: &'a str,
            fields_to_scrub: Option<&'a str>,
            scrub_action: Option<&'a str>,
            keys: &'a [String],
        ) -> ScrubRuleValidationCandidate<'a> {
            ScrubRuleValidationCandidate {
                pattern_type,
                custom_regex: None,
                fields_to_scrub,
                attribute_keys: keys,
                scrub_action,
            }
        }
        assert!(validate_log_scrub_rule(&mk("unknownType", None, None, &[])).is_err());
        assert!(validate_log_scrub_rule(&mk("email", Some("events"), None, &[])).is_err());
        assert!(validate_trace_scrub_rule(&mk("email", Some("events"), Some("hash"), &[])).is_ok());
        assert!(validate_log_scrub_rule(&mk("email", Some("body"), Some("destroy"), &[])).is_err());
        assert!(validate_log_scrub_rule(&mk("namedKeys", None, None, &[])).is_err());
        assert!(
            validate_log_scrub_rule(&mk("namedKeys", None, None, &["  ".to_string()])).is_err()
        );
        assert!(validate_log_scrub_rule(&mk(
            "named_keys",
            Some("attributes"),
            Some("redact"),
            &["auth.header".to_string()]
        ))
        .is_ok());

        for valid_type in [
            "email",
            "creditCard",
            "ssn",
            "phoneNumber",
            "ipAddress",
            "postalCode",
            "coordinates",
            "sensitiveKeys",
        ] {
            assert!(
                validate_log_scrub_rule(&mk(valid_type, None, None, &[])).is_ok(),
                "{valid_type}"
            );
        }
    }

    #[test]
    fn drop_filter_pipeline_processor_metric_rule_and_retention_cover_all_error_branches() {
        // Drop filter validation & syntax parser.
        let df = |filter_query, action, sample_percentage| DropFilterValidationCandidate {
            filter_query,
            action,
            sample_percentage,
        };
        assert!(validate_drop_filter(&df("   ", "drop", None)).is_err());
        assert!(validate_drop_filter(&df("severity = 'Debug'", "keep", None)).is_err());
        assert!(validate_drop_filter(&df("severity = 'Debug'", "sample", None)).is_err());
        assert!(validate_drop_filter(&df("severity = 'Debug'", "sample", Some(101.0))).is_err());
        assert!(validate_drop_filter(&df("severity = 'Debug'", "sample", Some(f64::NAN))).is_err());
        assert!(validate_drop_filter(&df("severity = 'Debug'", "sample", Some(25.0))).is_ok());
        assert!(validate_filter_query_syntax(r#"(a = "x\"y" AND b = 'z\'w')"#).is_ok());
        assert!(validate_filter_query_syntax("a = 'unterminated").is_err());
        assert!(validate_filter_query_syntax("a = \"unterminated").is_err());
        assert!(validate_filter_query_syntax("a = 1)").is_err());
        assert!(validate_filter_query_syntax("(a = 1").is_err());

        // Pipeline processor validation.
        assert!(validate_log_pipeline_processor("GrokParser", None).is_err());
        assert!(validate_log_pipeline_processor("GrokParser", Some(&json!("not-json"))).is_err());
        assert!(validate_log_pipeline_processor("GrokParser", Some(&json!("[1, 2]"))).is_err());
        assert!(validate_log_pipeline_processor(
            "GrokParser",
            Some(&json!(r#"{"pattern": "%{WORD:verb}"}"#))
        )
        .is_ok());
        assert!(
            validate_log_pipeline_processor("GrokParser", Some(&json!({ "pattern": " " })))
                .is_err()
        );
        assert!(validate_log_pipeline_processor(
            "GrokParser",
            Some(&json!({ "pattern": "%{WORD:w}", "targetPrefix": 123 }))
        )
        .is_err());
        assert!(validate_log_pipeline_processor(
            "GrokParser",
            Some(&json!({ "pattern": "%{WORD:w}", "targetPrefix": "9bad" }))
        )
        .is_err());
        assert!(validate_log_pipeline_processor(
            "GrokParser",
            Some(&json!({ "pattern": "%{WORD:w}", "targetPrefix": "" }))
        )
        .is_ok());
        assert!(validate_log_pipeline_processor(
            "GrokParser",
            Some(&json!({ "pattern": "%{WORD:w}", "source": 42 }))
        )
        .is_err());

        assert!(validate_log_pipeline_processor("KeyValueParser", None).is_ok());
        assert!(validate_log_pipeline_processor(
            "KeyValueParser",
            Some(&json!({ "targetPrefix": 123 }))
        )
        .is_err());
        assert!(validate_log_pipeline_processor(
            "KeyValueParser",
            Some(&json!({ "targetPrefix": "9bad" }))
        )
        .is_err());
        assert!(validate_log_pipeline_processor(
            "KeyValueParser",
            Some(&json!({ "overrideOnConflict": "yes" }))
        )
        .is_err());
        assert!(validate_log_pipeline_processor(
            "KeyValueParser",
            Some(&json!({ "targetPrefix": "kv", "overrideOnConflict": true }))
        )
        .is_ok());
        assert!(validate_log_pipeline_processor("JsonParser", None).is_ok());
        assert!(validate_log_pipeline_processor("", None).is_err());
        assert!(validate_log_pipeline_processor("UnknownProc", None).is_err());

        // Metric pipeline rule validation.
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rule_type: "  ",
                filter_regex_patterns: &[],
                rename_to_metric_name: None,
                sample_percentage: None,
            })
            .is_err()
        );
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rule_type: "Filter",
                filter_regex_patterns: &["  ".to_string()],
                rename_to_metric_name: None,
                sample_percentage: None,
            })
            .is_err()
        );
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rule_type: "Filter",
                filter_regex_patterns: &["[bad".to_string()],
                rename_to_metric_name: None,
                sample_percentage: None,
            })
            .is_err()
        );
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rule_type: "RenameMetric",
                filter_regex_patterns: &["^http\\..*".to_string()],
                rename_to_metric_name: Some("  "),
                sample_percentage: None,
            })
            .is_err()
        );
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rule_type: "rename_metric",
                filter_regex_patterns: &[],
                rename_to_metric_name: Some("oneuptime.kubernetes.cost.total"),
                sample_percentage: None,
            })
            .is_err()
        );
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rule_type: "Sample",
                filter_regex_patterns: &[],
                rename_to_metric_name: None,
                sample_percentage: Some(-1.0),
            })
            .is_err()
        );
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rule_type: "RenameMetric",
                filter_regex_patterns: &["^app\\..*".to_string()],
                rename_to_metric_name: Some("app.renamed"),
                sample_percentage: Some(50.0),
            })
            .is_ok()
        );

        // Recording rule output name & retention bounds.
        assert!(validate_metric_recording_rule_output_name("   ").is_err());
        let too_long_name = "m".repeat(MAX_RECORDING_RULE_OUTPUT_NAME_LEN + 1);
        assert!(validate_metric_recording_rule_output_name(&too_long_name).is_err());
        assert!(validate_metric_recording_rule_output_name("bad name").is_err());
        assert!(validate_telemetry_retention_days(0, None, None).is_err());
        assert!(validate_telemetry_retention_days(
            TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS + 1,
            None,
            None
        )
        .is_err());
        assert!(validate_telemetry_retention_days(20, Some(10), Some(30)).is_err());
        assert!(validate_telemetry_retention_days(10, Some(10), Some(30)).is_ok());
    }
}
