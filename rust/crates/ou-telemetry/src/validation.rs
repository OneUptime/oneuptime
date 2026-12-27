//! Save-time validation for telemetry rules, filters, pipelines, recording rules,
//! and retention limits (`#14439` Findings 5, 6 & 7).
//!
//! Exposed for `ou-model-hooks` create/update hooks so no scrub rule, drop filter,
//! Grok/KV pipeline processor, metric pipeline rule, recording rule, or retention
//! override that cannot work can be saved silently.

use crate::pipelines::{
    compile_grok_pattern_checked, is_reserved_metric_name, metric_filter_pattern_type,
    resolve_key_value_parser_options, ScrubPatternType,
};
use crate::retention_limits::RetentionMaximum;
use crate::scrub_rules::{keys_refusal, pattern_type, PATTERN_TYPES};
use ou_config::js;
use ou_model_hooks::linear_pattern::{
    check_scrub_rule_custom_regex, describe_pattern_problem_reason, linear_regexp, LinearRefusal,
    PatternCheck,
};
use serde_json::Value;
use thiserror::Error;

/// Minimum allowed telemetry retention in days (`TELEMETRY_RETENTION_MIN_DAYS`).
pub const TELEMETRY_RETENTION_MIN_DAYS: i64 = 1;
/// Hard ceiling for configurable telemetry retention in days (`TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS`).
pub const TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS: i64 = 3650;
/// Maximum allowed metric recording rule output metric name length.
pub const MAX_RECORDING_RULE_OUTPUT_NAME_LEN: usize = 256;
/// The shares of matching records a Sample drop filter may keep (`MIN_SAMPLE_PERCENTAGE` to
/// `MAX_SAMPLE_PERCENTAGE`): keeping none is what Drop is for, and keeping all drops nothing.
const SAMPLE_PERCENTAGES: std::ops::RangeInclusive<f64> = 1.0..=99.0;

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
    /// The attributes it names, as [`crate::scrub_rules::scrub_rule_key_texts`] reads them
    /// (required when `pattern_type == "namedKeys"`).
    pub attribute_keys: &'a [String],
    /// Stored `scrubAction` (`"mask"`, `"hash"`, `"redact"`).
    pub scrub_action: Option<&'a str>,
}

const VALID_LOG_SCRUB_FIELDS: &[&str] = &["body", "attributes", "both"];
const VALID_TRACE_SCRUB_FIELDS: &[&str] = &["name", "attributes", "events", "all"];
const VALID_SCRUB_ACTIONS: &[&str] = &["redact", "mask", "hash"];

/// Refuses the pattern of a Custom Regex rule that ingest could not scrub with, in words a person
/// can act on (`getScrubRuleCustomRegexRefusal`).
fn validate_custom_scrub_regex(
    pattern: Option<&str>,
    record_noun: &str,
) -> Result<(), TelemetryValidationError> {
    let Some(problem) = check_scrub_rule_custom_regex(pattern) else {
        return Ok(());
    };
    Err(err(match problem {
        PatternCheck::Missing => "A Custom Regex rule needs a regular expression to match. Without one it scrubs nothing. Enter the pattern, or pick another pattern type.".to_string(),
        PatternCheck::Invalid(reason) => format!("The custom pattern is not a valid regular expression ({reason}), so the rule would scrub nothing. Fix the pattern, or pick another pattern type."),
        PatternCheck::CannotRun(reason) => format!("The custom pattern {} Until then the rule would scrub nothing.", describe_pattern_problem_reason(reason)),
        PatternCheck::MatchesEmptyText => format!("The custom pattern matches empty text, so it would put its replacement between every character of your {record_noun}. Make it match at least one character."),
    }))
}

/// Refuses a rule that ingest could not scrub with as it is written, in words a person can act
/// on (`validateScrubRule`).
fn validate_scrub_rule_inner(
    candidate: &ScrubRuleValidationCandidate<'_>,
    valid_fields: &[&str],
    record_noun: &str,
) -> Result<(), TelemetryValidationError> {
    let types = PATTERN_TYPES.map(|(name, _)| name).join(", ");
    let written_type = candidate.pattern_type;
    if written_type.trim().is_empty() {
        return Err(err(format!("Pattern type is required: one of {types}.")));
    }
    let pattern_type = pattern_type(written_type).ok_or_else(|| {
        err(format!("Pattern type \"{written_type}\" is not one ingest can scrub with, so the rule would scrub nothing. Use one of {types}."))
    })?;

    // A rule for sensitive keys reads every attribute, whatever fields it names.
    let fields = candidate.fields_to_scrub.filter(|fields| {
        pattern_type != ScrubPatternType::SensitiveKeys && !valid_fields.contains(fields)
    });
    if let Some(fields) = fields {
        return Err(err(format!(
            "Fields to scrub \"{fields}\" is not one ingest knows, so the rule would scrub none of your {record_noun}' fields. Use one of {}.",
            valid_fields.join(", ")
        )));
    }

    let action = candidate
        .scrub_action
        .filter(|action| !action.trim().is_empty() && !VALID_SCRUB_ACTIONS.contains(action));
    if let Some(action) = action {
        return Err(err(format!(
            "Scrub action \"{action}\" is not one ingest knows. Use one of {}.",
            VALID_SCRUB_ACTIONS.join(", ")
        )));
    }

    if let Some(refusal) = keys_refusal(pattern_type, candidate.attribute_keys) {
        return Err(err(refusal));
    }
    if pattern_type == ScrubPatternType::Custom {
        validate_custom_scrub_regex(candidate.custom_regex, record_noun)?;
    }
    Ok(())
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
    validate_scrub_rule_inner(candidate, VALID_TRACE_SCRUB_FIELDS, "spans")
}

/// Candidate fields for validating a `LogDropFilter` or `TraceDropFilter`.
#[derive(Debug, Clone)]
pub struct DropFilterValidationCandidate<'a> {
    /// Filter query expression (e.g. `severityText = 'Debug'`).
    pub filter_query: &'a str,
    /// Action (`"drop"` or `"sample"`).
    pub action: &'a str,
    /// Percentage to keep (a whole number from 1 to 99, required when `action == "sample"`).
    pub sample_percentage: Option<f64>,
    /// What the filter reads, as the refusal calls it: `"logs"` or `"spans"`.
    pub record_noun: &'a str,
}

/// Validates a drop filter before create or update (`validateDropFilter`), in Node's words.
pub fn validate_drop_filter(
    candidate: &DropFilterValidationCandidate<'_>,
) -> Result<(), TelemetryValidationError> {
    let record_noun = candidate.record_noun;
    let query = candidate.filter_query.trim();
    if query.is_empty() {
        return Err(err(format!("Filter query is required. A drop filter with an empty query matches every record, which would discard all of this project's {record_noun}. Add a condition, or delete the filter.")));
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
        let Some(pct) = candidate.sample_percentage.filter(|pct| pct.is_finite()) else {
            return Err(err(format!("Sample percentage is required when the action is \"Sample\". Enter the percentage of matching {record_noun} to keep, between 1 and 99.")));
        };
        if !SAMPLE_PERCENTAGES.contains(&pct) || pct.fract() != 0.0 {
            let whole = if pct.fract() == 0.0 {
                ""
            } else {
                "a whole number "
            };
            return Err(err(format!("Sample percentage must be {whole}between 1 and 99. Use the \"Drop\" action to discard every matching record, or disable the filter to keep every one.")));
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

/// The most characters a parser's target prefix may have: it is written before the name of each
/// attribute the parser finds.
const MAX_TARGET_PREFIX_LENGTH: usize = 256;

/// Refuses the target prefix of a parser that is no text, too long, or no start of a name.
fn validate_target_prefix(given: Option<&Value>) -> Result<(), TelemetryValidationError> {
    let Some(given) = given.filter(|given| !given.is_null()) else {
        return Ok(());
    };
    let Some(prefix) = given.as_str() else {
        return Err(err("Target prefix must be text."));
    };
    let trimmed = prefix.trim();
    if trimmed.chars().count() > MAX_TARGET_PREFIX_LENGTH {
        return Err(err(format!(
            "Target prefix cannot be longer than {MAX_TARGET_PREFIX_LENGTH} characters."
        )));
    }
    if !is_valid_target_prefix(trimmed) {
        return Err(err(format!(
            "\"{prefix}\" is not a valid target prefix. Use letters, digits, and . _ - : @ (starting with a letter or underscore)."
        )));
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
            validate_target_prefix(obj.get("targetPrefix"))?;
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
            validate_target_prefix(obj.get("targetPrefix"))?;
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
    /// What the rule does: `Filter`, `Drop`, `RenameMetric`, `RenameAttribute`, `AddAttribute`,
    /// `RemoveAttribute`, `RedactAttribute` or `Sample`.
    pub rule_type: &'a str,
    /// The metric's name or the attribute's key a rename takes.
    pub rename_from: Option<&'a str>,
    /// The name or key it gives.
    pub rename_to: Option<&'a str>,
    /// The attribute a rule adds, removes or redacts.
    pub attribute_key: Option<&'a str>,
    /// The rule's filters: a list, or one written as JSON text.
    pub filters: Option<&'a Value>,
    /// The share of data points a `Sample` rule keeps.
    pub sample_percentage: Option<f64>,
}

/// Refuses a filter of a metric rule that ingest could never match, with what to change
/// (`validateMetricPipelineRuleFilters`): a pattern that does not run on the engine ingest runs
/// it on, or a pattern type there is not. Only what a create or an update sends is judged: a rule
/// saved before can still be renamed or switched off.
pub fn validate_metric_pipeline_rule_filters(
    filters: Option<&Value>,
) -> Result<(), TelemetryValidationError> {
    for (index, filter) in listed_filters(filters).iter().enumerate() {
        let number = index + 1;
        let value = filter.get("value").filter(|value| !value.is_null());
        let text = value.and_then(Value::as_str);
        match filter.get("conditionType").and_then(Value::as_str) {
            Some("Matches Pattern Type") if text.and_then(metric_filter_pattern_type).is_none() => {
                let named = value.map(js::value_to_string).unwrap_or_default();
                return Err(err(format!("Filter {number}: \"{named}\" is no pattern type, so the filter would never match. Pick Email Address, Credit Card Number, SSN, Phone Number or IP Address.")));
            }
            Some("Matches Regex" | "Does Not Match Regex") => {
                let problem = match text.map(|pattern| linear_regexp(pattern, "")) {
                    None | Some(Ok(_)) => continue,
                    Some(Err(LinearRefusal::Problem(reason))) => {
                        describe_pattern_problem_reason(reason).to_string()
                    }
                    Some(Err(LinearRefusal::Syntax(reason))) => format!("is not a valid regular expression ({reason}), so the filter would never match. Fix the pattern."),
                };
                return Err(err(format!("Filter {number}: the pattern {problem}")));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The filters of a metric rule as a save sends them: a list, or one written as JSON text.
fn listed_filters(filters: Option<&Value>) -> Vec<Value> {
    match filters {
        Some(Value::Array(filters)) => filters.clone(),
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Refuses a rule that does not say what its type acts on, with what is missing. Ingest would
/// leave every data point as it is while the list shows the rule as one that works, and a rename
/// that names no metric would have all of them stored under one name.
pub fn validate_metric_pipeline_rule_is_complete(
    rule: &MetricPipelineRuleValidationCandidate<'_>,
) -> Result<(), TelemetryValidationError> {
    let is_empty = |text: Option<&str>| text.is_none_or(|text| js::trim(text).is_empty());
    let has_name_filter = || {
        listed_filters(rule.filters)
            .iter()
            .any(|filter| filter.get("checkOn").and_then(Value::as_str) == Some("Metric Name"))
    };
    let missing = match rule.rule_type {
        "RenameMetric" if is_empty(rule.rename_from) && !has_name_filter() => "Enter the current name of the metric to rename under Rename From (renameFromKey), or add a filter on Metric Name. Without either, the rule does not say which metric to rename.",
        "RenameAttribute" if is_empty(rule.rename_from) => "Enter the attribute to rename under Rename From (renameFromKey). Without it, the rule would change nothing.",
        "RenameAttribute" if is_empty(rule.rename_to) => "Enter the attribute's new key under Rename To (renameToKey). Without it, the rule would change nothing.",
        "AddAttribute" | "RemoveAttribute" | "RedactAttribute" if is_empty(rule.attribute_key) => "Enter the attribute to act on under Attribute Key (addAttributeKey). Without it, the rule would change nothing.",
        "Sample" if rule.sample_percentage.is_none() => "Enter the percentage of data points to keep under Sample Percentage (samplePercentage). Without it, the rule would keep all of them.",
        _ => return Ok(()),
    };
    Err(err(missing))
}

/// Validates a `MetricPipelineRule` before create or update: what it does, not what it matches
/// ([`validate_metric_pipeline_rule_filters`]).
pub fn validate_metric_pipeline_rule(
    candidate: &MetricPipelineRuleValidationCandidate<'_>,
) -> Result<(), TelemetryValidationError> {
    if candidate.rule_type.trim().is_empty() {
        return Err(err("Metric pipeline rule type is required."));
    }
    if candidate.rule_type == "RenameMetric" {
        let target = candidate.rename_to.map(js::trim).unwrap_or_default();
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
    if trimmed.chars().count() > MAX_RECORDING_RULE_OUTPUT_NAME_LEN {
        return Err(err(format!(
            "Output metric name cannot exceed {MAX_RECORDING_RULE_OUTPUT_NAME_LEN} characters."
        )));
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
    RetentionMaximum::of(project_override_max, server_max).map(|maximum| maximum.days)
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

    /// A rule that renames `app.name`, and can be saved.
    fn metric_rule() -> MetricPipelineRuleValidationCandidate<'static> {
        MetricPipelineRuleValidationCandidate {
            rule_type: "RenameMetric",
            rename_from: Some("app.name"),
            rename_to: Some("app.renamed"),
            attribute_key: None,
            filters: None,
            sample_percentage: None,
        }
    }

    #[test]
    fn a_rename_says_which_metric_it_is_for() {
        let is_told = |name: Option<&str>, filters: Option<&Value>| {
            validate_metric_pipeline_rule_is_complete(&MetricPipelineRuleValidationCandidate {
                rename_from: name,
                filters,
                ..metric_rule()
            })
            .is_ok()
        };
        let filter = |check_on: &str| json!([{ "checkOn": "Attribute" }, { "checkOn": check_on }]);
        let (on_the_name, on_attributes) = (filter("Metric Name"), filter("Attribute"));
        let as_text = json!(on_the_name.to_string());
        assert!(is_told(Some("app.name"), None));
        assert!(is_told(Some("app.name"), Some(&on_attributes)));
        for unnamed in [None, Some(""), Some(" \t")] {
            assert!(is_told(unnamed, Some(&on_the_name)));
            assert!(is_told(unnamed, Some(&as_text)));
            for filters in [None, Some(&on_attributes), Some(&json!([]))] {
                assert!(!is_told(unnamed, filters));
            }
        }
    }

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
            fields_to_scrub: Some("all"),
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
        let named = ["auth.header".to_string()];
        let written = |pattern_type, fields, action| {
            validate_log_scrub_rule(&mk(pattern_type, Some(fields), Some(action), &named))
        };
        assert!(written("namedKeys", "attributes", "redact").is_ok());
        // Another spelling is one that ingest does not know: the rule would hide nothing.
        assert!(written("named_keys", "attributes", "redact").is_err());
        assert!(written("namedKeys", "Attributes", "redact").is_err());
        assert!(written("namedKeys", "attributes", "Hash").is_err());
        assert!(validate_trace_scrub_rule(&mk("email", Some("both"), None, &[])).is_err());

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
    fn a_target_prefix_has_at_most_256_characters() {
        for parser in ["GrokParser", "KeyValueParser"] {
            let saved = |length: usize| {
                let prefix = "p".repeat(length);
                let configuration = json!({ "pattern": "%{WORD:w}", "targetPrefix": prefix });
                validate_log_pipeline_processor(parser, Some(&configuration))
            };
            assert_eq!(saved(256), Ok(()));
            let refusal = "Target prefix cannot be longer than 256 characters.";
            assert_eq!(saved(257), Err(err(refusal)));
        }
    }

    #[test]
    fn drop_filter_pipeline_processor_metric_rule_and_retention_cover_all_error_branches() {
        // Drop filter validation & syntax parser.
        let df = |filter_query, action, sample_percentage| DropFilterValidationCandidate {
            filter_query,
            action,
            sample_percentage,
            record_noun: "logs",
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
                ..metric_rule()
            })
            .is_err()
        );
        let filters = |filters: Value| validate_metric_pipeline_rule_filters(Some(&filters));
        assert!(filters(json!([{ "conditionType": "Matches Regex", "value": "[bad" }])).is_err());
        assert!(filters(json!(
            r#"[{ "conditionType": "Matches Regex", "value": "[bad" }]"#
        ))
        .is_err());
        // Nothing to judge: another condition, no pattern, no list.
        assert!(filters(json!([{ "conditionType": "Contains", "value": "[bad" }, null])).is_ok());
        assert!(filters(json!([{ "conditionType": "Matches Regex" }])).is_ok());
        assert!(filters(json!("not a list")).is_ok());
        assert!(validate_metric_pipeline_rule_filters(None).is_ok());
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rename_to: Some("  "),
                ..metric_rule()
            })
            .is_err()
        );
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rename_to: Some("oneuptime.kubernetes.cost.total"),
                ..metric_rule()
            })
            .is_err()
        );
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                rule_type: "Sample",
                sample_percentage: Some(-1.0),
                ..metric_rule()
            })
            .is_err()
        );
        assert!(
            validate_metric_pipeline_rule(&MetricPipelineRuleValidationCandidate {
                sample_percentage: Some(50.0),
                ..metric_rule()
            })
            .is_ok()
        );

        // Recording rule output name & retention bounds.
        assert!(validate_metric_recording_rule_output_name("   ").is_err());
        let too_long_name = "m".repeat(MAX_RECORDING_RULE_OUTPUT_NAME_LEN + 1);
        assert!(validate_metric_recording_rule_output_name(&too_long_name).is_err());
        assert_eq!(
            validate_metric_recording_rule_output_name(" Orders per minute "),
            Ok("Orders per minute".to_string())
        );
        // Characters are counted, not bytes.
        let in_japanese = "\u{6ce8}".repeat(MAX_RECORDING_RULE_OUTPUT_NAME_LEN);
        assert!(validate_metric_recording_rule_output_name(&in_japanese).is_ok());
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
