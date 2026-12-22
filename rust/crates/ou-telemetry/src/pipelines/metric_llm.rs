//! MetricPipelineRuleService and LLM pricing / GenAI span enrichment.

use super::*;
use MetricFilterConditionType as Condition;

// ============================================================================
// 6. MetricPipelineRuleService (Service-Scoped Before Project-Wide, All 8 Types)
// ============================================================================

/// All 8 `MetricPipelineRuleType` variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricPipelineRuleType {
    /// Keep only matching rows; drop non-matching rows.
    Filter,
    /// Drop matching rows.
    Drop,
    /// Keep `sample_percentage`% of matching rows.
    Sample,
    /// Rename metric name (forbids reserved OneUptime prefixes!).
    RenameMetric,
    /// Rename attribute key (`rename_from_key` -> `rename_to_key`).
    RenameAttribute,
    /// Add or overwrite attribute (`add_attribute_key` = `add_attribute_value`).
    AddAttribute,
    /// Remove attribute (`add_attribute_key`).
    RemoveAttribute,
    /// Redact attribute (`add_attribute_key` = `redact_replacement`).
    RedactAttribute,
}

/// Filter combinator (`All` = AND, `Any` = OR).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MetricFilterCombinator {
    /// All conditions must match.
    #[default]
    All,
    /// Any condition may match.
    Any,
}

/// Target field of a metric pipeline filter condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricFilterCheckOn {
    /// Metric name (`row.name`).
    MetricName,
    /// Specific attribute value (`row.attributes[attribute_key]`).
    Attribute,
}

/// Condition operator for a metric pipeline filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricFilterConditionType {
    /// Exact equality.
    Equals,
    /// Inequality.
    NotEquals,
    /// Substring match.
    Contains,
    /// Linear-time `regex-automata` match.
    MatchesRegex,
    /// Negated linear-time regex match.
    DoesNotMatchRegex,
    /// Attribute key exists.
    IsPresent,
    /// Attribute key absent.
    IsNotPresent,
    /// Attribute value is empty or absent.
    IsEmpty,
    /// Attribute value is present and non-empty.
    IsNotEmpty,
    /// The text does not hold the value.
    NotContains,
    /// The text starts with the value.
    StartsWith,
    /// The text ends with the value.
    EndsWith,
    /// The text holds what the built-in scrub pattern the value names finds
    /// (email, creditCard, ssn, phoneNumber, ipAddress, postalCode, coordinates).
    MatchesPatternType,
    /// A check or condition Node does not know: never holds.
    Never,
}

/// Single filter predicate on a `MetricPipelineRule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricRuleFilter {
    /// Check metric name or an attribute.
    pub check_on: MetricFilterCheckOn,
    /// Attribute key (when `check_on == Attribute`).
    pub attribute_key: Option<String>,
    /// Condition type.
    pub condition_type: MetricFilterConditionType,
    /// Comparison value or regex pattern.
    pub value: Option<String>,
}

/// Configured metric pipeline rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricPipelineRule {
    /// Rule ID.
    pub id: String,
    /// Optional service ID scope (`Some` = service-scoped, runs BEFORE project-wide rules).
    pub service_id: Option<String>,
    /// Rule type.
    pub rule_type: MetricPipelineRuleType,
    /// Filter combinator (`All` or `Any`).
    pub filter_condition: MetricFilterCombinator,
    /// Filter predicates (empty matches all rows).
    pub filters: Vec<MetricRuleFilter>,
    /// Source key for `RenameAttribute`.
    pub rename_from_key: Option<String>,
    /// Target name/key for `RenameMetric` or `RenameAttribute`.
    pub rename_to_key: Option<String>,
    /// Attribute key for `AddAttribute`, `RemoveAttribute`, `RedactAttribute`.
    pub add_attribute_key: Option<String>,
    /// Attribute value for `AddAttribute`.
    pub add_attribute_value: Option<String>,
    /// Replacement string for `RedactAttribute` (defaults to `[REDACTED]`).
    pub redact_replacement: Option<String>,
    /// Percentage to keep for `Sample` (defaults to 100).
    pub sample_percentage: Option<f64>,
    /// Evaluation order ascending within tier.
    pub sort_order: i32,
}

/// Returns `true` if `metric_name` begins with a reserved OneUptime prefix,
/// lowercased and trimmed as JavaScript does - except that Node's
/// session-replay check does not trim.
pub fn is_reserved_metric_name(metric_name: &str) -> bool {
    let lower = metric_name.to_lowercase();
    let trimmed = lower.trim_matches(is_js_space);
    RESERVED_METRIC_PREFIXES.iter().any(|prefix| {
        let name = if *prefix == SESSION_REPLAY_METRIC_PREFIX {
            lower.as_str()
        } else {
            trimmed
        };
        name.starts_with(prefix)
    })
}

/// Metric pipeline rule engine (service-scoped rules before project-wide rules).
#[derive(Debug, Default)]
pub struct MetricPipelineRuleService;

impl MetricPipelineRuleService {
    /// Applies all applicable rules to `row`. Returns `Some(row)` if surviving,
    /// or `None` if dropped (including when the rules leave it renamed into a
    /// reserved OneUptime prefix).
    pub fn apply_rules<F: FnMut() -> f64>(
        row: MetricItemV3,
        all_rules: &[MetricPipelineRule],
        mut random_unit_fn: F,
    ) -> Option<MetricItemV3> {
        Self::apply_rules_with(row, all_rules, &mut random_unit_fn)
    }

    pub(super) fn apply_rules_with(
        mut row: MetricItemV3,
        all_rules: &[MetricPipelineRule],
        random_unit_fn: &mut dyn FnMut() -> f64,
    ) -> Option<MetricItemV3> {
        let original_name = row.name.clone();

        let mut service_rules: Vec<&MetricPipelineRule> = all_rules
            .iter()
            .filter(|r| r.service_id.as_deref() == Some(row.primary_entity_id.as_str()))
            .collect();
        service_rules.sort_by_key(|r| r.sort_order);

        let mut project_rules: Vec<&MetricPipelineRule> = all_rules
            .iter()
            .filter(|r| r.service_id.as_deref().is_none_or(str::is_empty))
            .collect();
        project_rules.sort_by_key(|r| r.sort_order);

        let mut dirty_keys = false;
        for rule in service_rules.into_iter().chain(project_rules) {
            row = Self::apply_one(row, rule, &mut dirty_keys, random_unit_fn)?;
        }

        if row.name != original_name && is_reserved_metric_name(&row.name) {
            return None;
        }

        if dirty_keys {
            // In JavaScript's order: by UTF-16 code unit.
            let mut keys: Vec<String> = row.attributes.keys().cloned().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            row.attribute_keys = keys;
        }
        Some(row)
    }

    pub(super) fn apply_one(
        mut row: MetricItemV3,
        rule: &MetricPipelineRule,
        dirty_keys: &mut bool,
        random_unit_fn: &mut dyn FnMut() -> f64,
    ) -> Option<MetricItemV3> {
        if !Self::matches_rule(&row, rule) {
            // A filter keeps only the rows it matches; any other rule leaves
            // the rest as they are.
            return (rule.rule_type != MetricPipelineRuleType::Filter).then_some(row);
        }

        match rule.rule_type {
            MetricPipelineRuleType::Filter => Some(row),
            MetricPipelineRuleType::Drop => None,
            MetricPipelineRuleType::Sample => {
                let pct = rule.sample_percentage.unwrap_or(100.0);
                if random_unit_fn() * 100.0 >= pct {
                    None
                } else {
                    Some(row)
                }
            }
            MetricPipelineRuleType::RenameMetric => {
                if let Some(to) = rule.rename_to_key.as_deref().filter(|s| !s.is_empty()) {
                    row.name = to.to_string();
                }
                Some(row)
            }
            MetricPipelineRuleType::RenameAttribute => {
                if let (Some(from), Some(to)) = (
                    rule.rename_from_key.as_deref().filter(|s| !s.is_empty()),
                    rule.rename_to_key.as_deref().filter(|s| !s.is_empty()),
                ) {
                    // Written under the new key, then the old one let go: a rule
                    // that renames a key to itself removes it, as Node's does.
                    if let Some(val) = row.attributes.get(from).cloned() {
                        row.attributes.insert(to.to_string(), val);
                        row.attributes.remove(from);
                        *dirty_keys = true;
                    }
                }
                Some(row)
            }
            MetricPipelineRuleType::AddAttribute => {
                if let Some(key) = rule.add_attribute_key.as_deref().filter(|s| !s.is_empty()) {
                    row.attributes.insert(
                        key.to_string(),
                        rule.add_attribute_value.clone().unwrap_or_default(),
                    );
                    *dirty_keys = true;
                }
                Some(row)
            }
            MetricPipelineRuleType::RemoveAttribute => {
                if let Some(key) = rule.add_attribute_key.as_deref().filter(|s| !s.is_empty()) {
                    if row.attributes.remove(key).is_some() {
                        *dirty_keys = true;
                    }
                }
                Some(row)
            }
            MetricPipelineRuleType::RedactAttribute => {
                if let Some(key) = rule.add_attribute_key.as_deref().filter(|s| !s.is_empty()) {
                    if let Some(slot) = row.attributes.get_mut(key) {
                        *slot = rule
                            .redact_replacement
                            .clone()
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| SCRUB_REDACTED_TEXT.to_string());
                    }
                }
                Some(row)
            }
        }
    }

    pub(super) fn matches_rule(row: &MetricItemV3, rule: &MetricPipelineRule) -> bool {
        if rule.filters.is_empty() {
            return true;
        }
        match rule.filter_condition {
            MetricFilterCombinator::All => rule
                .filters
                .iter()
                .all(|f| Self::eval_condition(row, f, rule.rule_type)),
            MetricFilterCombinator::Any => rule
                .filters
                .iter()
                .any(|f| Self::eval_condition(row, f, rule.rule_type)),
        }
    }

    /// Whether a filter holds for a row, as Node's `evaluateFilter` asks it.
    pub(super) fn eval_condition(
        row: &MetricItemV3,
        filter: &MetricRuleFilter,
        rule_type: MetricPipelineRuleType,
    ) -> bool {
        // The value asked of, and the key of the attribute holding it.
        let (val, key) = match filter.check_on {
            MetricFilterCheckOn::MetricName => (row.name.as_str(), None),
            MetricFilterCheckOn::Attribute => {
                let Some(key) = filter
                    .attribute_key
                    .as_deref()
                    .map(trim_js)
                    .filter(|s| !s.is_empty())
                else {
                    return false;
                };
                let value = row.attributes.get(key);
                match filter.condition_type {
                    Condition::IsPresent => return value.is_some(),
                    Condition::IsNotPresent => return value.is_none(),
                    Condition::IsEmpty => return value.is_none_or(String::is_empty),
                    Condition::IsNotEmpty => return value.is_some_and(|v| !v.is_empty()),
                    _ => {}
                }
                let Some(value) = value else {
                    return false;
                };
                (value.as_str(), Some(key))
            }
        };
        let target = filter.value.as_deref().unwrap_or("");
        match filter.condition_type {
            Condition::Equals => val == target,
            Condition::NotEquals => val != target,
            Condition::Contains => val.contains(target),
            Condition::NotContains => !val.contains(target),
            Condition::StartsWith => val.starts_with(target),
            Condition::EndsWith => val.ends_with(target),
            Condition::MatchesRegex | Condition::DoesNotMatchRegex => {
                let Some(re) = compile_metric_filter_regex(target) else {
                    return false;
                };
                let matched = re.test(val)
                    || (filter.condition_type == Condition::MatchesRegex
                        && is_hiding_metric_rule_type(rule_type)
                        && matches_in_other_readings(&re, val));
                if filter.condition_type == Condition::MatchesRegex {
                    matched
                } else {
                    !matched
                }
            }
            Condition::MatchesPatternType => builtin_pattern_holds(target, val, key),
            // Asked of a metric's name, which is always there, Node compares
            // none of these.
            Condition::IsPresent
            | Condition::IsNotPresent
            | Condition::IsEmpty
            | Condition::IsNotEmpty
            | Condition::Never => false,
        }
    }
}

/// Maximum number of metric filter regex patterns memoized per process
/// (matching Node's `MetricPipelineEngine` `REGEX_MEMO_MAX_ENTRIES`).
pub(super) const METRIC_REGEX_CACHE_MAX_ENTRIES: usize = 1000;

/// Maximum length of an invalid pattern stored directly in the memo table
/// (matching Node's `REGEX_MEMO_MAX_KEY_LENGTH`).
pub(super) const METRIC_REGEX_INVALID_CACHE_MAX_KEY_LEN: usize = 1000;

/// Compiles and caches a `MetricPipelineRuleService` regex filter with Node's
/// `getLinearRegExp` semantics (`ou_model_hooks::linear_pattern::linear_regexp`),
/// supporting JS lookaheads, lookbehinds, and inline modifier groups while
/// rejecting backreferences and oversized patterns.
pub(super) fn compile_metric_filter_regex(pattern: &str) -> Option<Arc<JsRegExp>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<JsRegExp>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let invalid_key = |pat: &str| -> String {
        if pat.len() <= METRIC_REGEX_INVALID_CACHE_MAX_KEY_LEN {
            pat.to_string()
        } else {
            let prefix: String = pat
                .chars()
                .take(METRIC_REGEX_INVALID_CACHE_MAX_KEY_LEN)
                .collect();
            format!("{}\0{prefix}", pat.len())
        }
    };
    {
        let guard = cache.lock();
        if let Some(entry) = guard.get(pattern) {
            return entry.clone();
        }
        if pattern.len() > METRIC_REGEX_INVALID_CACHE_MAX_KEY_LEN {
            let key = invalid_key(pattern);
            if let Some(entry @ None) = guard.get(&key) {
                return entry.clone();
            }
        }
    }
    let compiled = match linear_regexp(pattern, "") {
        Ok(re) => Some(re),
        Err(err) => {
            tracing::warn!(
                pattern_len = pattern.len(),
                reason = ?err,
                "MetricPipelineRuleService: invalid or non-linear regex filter pattern (treating as non-matching)"
            );
            None
        }
    };
    let mut guard = cache.lock();
    if guard.len() >= METRIC_REGEX_CACHE_MAX_ENTRIES {
        guard.clear();
    }
    let key = if compiled.is_some() {
        pattern.to_string()
    } else {
        invalid_key(pattern)
    };
    guard.insert(key, compiled.clone());
    compiled
}

/// Rule types that hide matched telemetry (`HIDING_RULE_TYPES` in Node's
/// `MetricPipelineEngine`): a `MatchesRegex` filter on these also tests
/// alternate readings (`TextReadings`), matching Data Security scrub rules.
pub(super) fn is_hiding_metric_rule_type(rule_type: MetricPipelineRuleType) -> bool {
    matches!(
        rule_type,
        MetricPipelineRuleType::Drop
            | MetricPipelineRuleType::RedactAttribute
            | MetricPipelineRuleType::RemoveAttribute
    )
}

/// Whether `re` matches `value` in any alternate reading (`matchesInOtherReadings`
/// in Node's `MetricPipelineEngine`: percent-decoded, `+`-as-space, non-ASCII
/// digits, fullwidth forms and letters).
pub(super) fn matches_in_other_readings(re: &JsRegExp, value: &str) -> bool {
    if !may_read_otherwise(value) {
        return false;
    }
    let units = JsString::from(value);
    let readings = TextReadings::new(units.as_js());
    let every = readings.readings_for(ReadingNeeds::EVERY);
    for reading in every.iter().skip(1) {
        let text = reading.text().to_string();
        if re.test(&text) {
            return true;
        }
    }
    false
}

/// Whether a value holds what the built-in scrub pattern `pattern_type` names finds
/// (`holdsPatternType`): the very finder a log or trace scrub rule of that type runs - what Data
/// Security calls an IP address, an email address, a card number, a phone number, a Social
/// Security number, a postal code or a precise location, found by its own detectors in every
/// reading they read (#10934, #10935, #10936, #10960, #11112, #11502) - a national number or nine
/// digits beside the word that names them (#11114), or under an attribute whose key names them, as
/// a log or trace rule reads one (`key`, #11383): `02012345678` under `user.phone`. A value that
/// names no such pattern type, and an empty value, match nothing.
pub(super) fn builtin_pattern_holds(pattern_type: &str, value: &str, key: Option<&str>) -> bool {
    let pattern_type = match pattern_type {
        "email" => ScrubPatternType::Email,
        "creditCard" => ScrubPatternType::CreditCard,
        "ssn" => ScrubPatternType::Ssn,
        "phoneNumber" => ScrubPatternType::PhoneNumber,
        "ipAddress" => ScrubPatternType::IpAddress,
        "postalCode" => ScrubPatternType::PostalCode,
        "coordinates" => ScrubPatternType::Coordinates,
        _ => return false,
    };
    if value.is_empty() {
        return false;
    }
    built_in_finder(pattern_type).is_some_and(|finder| {
        let hinted = finder.reads_under_key()
            && key.is_some_and(|key| does_key_name(key, finder.data_type_id()));
        !finder.find(value, hinted).is_empty()
    })
}

// ============================================================================
// 7. LlmModelPriceService & 17-Column OTel GenAI Span Extraction
// ============================================================================

/// Model pricing entry (USD per 1,000,000 tokens).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmModelPrice {
    /// Lowercase normalized model prefix (e.g. `"gpt-4o-mini"`, `"claude-sonnet-4-5"`).
    pub model_prefix: String,
    /// Input price USD / 1M tokens.
    pub input_price_per_million: f64,
    /// Output price USD / 1M tokens.
    pub output_price_per_million: f64,
    /// Optional prompt-cache read price USD / 1M tokens.
    pub cache_read_price_per_million: Option<f64>,
    /// Optional prompt-cache write price USD / 1M tokens.
    pub cache_write_price_per_million: Option<f64>,
}

/// JavaScript's `text.trim().toLowerCase()`.
pub(super) fn js_lowercase_trim(text: &str) -> String {
    text.trim_matches(is_js_space).to_lowercase()
}

/// A string's length as JavaScript counts it, in UTF-16 units.
pub(super) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(super) fn push_unique(cands: &mut Vec<String>, cand: String) {
    if !cands.contains(&cand) {
        cands.push(cand);
    }
}

pub(super) const ROUTING_PREFIX_TOKENS: &[&str] = &[
    "us",
    "eu",
    "apac",
    "jp",
    "au",
    "global",
    "anthropic",
    "openai",
    "google",
    "meta",
    "amazon",
    "mistral",
    "mistralai",
    "cohere",
    "ai21",
    "deepseek",
    "xai",
    "azure",
    "models",
];

/// Built-in LLM list-price catalog matching `LlmCostCatalog.ts`.
pub fn builtin_llm_pricing_catalog() -> &'static [LlmModelPrice] {
    static CATALOG: OnceLock<Vec<LlmModelPrice>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        vec![
            // OpenAI
            LlmModelPrice {
                model_prefix: "gpt-5.4-pro".into(),
                input_price_per_million: 30.0,
                output_price_per_million: 180.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5.4-mini".into(),
                input_price_per_million: 0.75,
                output_price_per_million: 4.5,
                cache_read_price_per_million: Some(0.075),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5.4-nano".into(),
                input_price_per_million: 0.2,
                output_price_per_million: 1.25,
                cache_read_price_per_million: Some(0.02),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5.4".into(),
                input_price_per_million: 2.5,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.25),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5-mini".into(),
                input_price_per_million: 0.25,
                output_price_per_million: 2.0,
                cache_read_price_per_million: Some(0.025),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5-nano".into(),
                input_price_per_million: 0.05,
                output_price_per_million: 0.4,
                cache_read_price_per_million: Some(0.005),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5".into(),
                input_price_per_million: 1.25,
                output_price_per_million: 10.0,
                cache_read_price_per_million: Some(0.125),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4.1-mini".into(),
                input_price_per_million: 0.4,
                output_price_per_million: 1.6,
                cache_read_price_per_million: Some(0.1),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4.1-nano".into(),
                input_price_per_million: 0.1,
                output_price_per_million: 0.4,
                cache_read_price_per_million: Some(0.025),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4.1".into(),
                input_price_per_million: 2.0,
                output_price_per_million: 8.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4o-mini".into(),
                input_price_per_million: 0.15,
                output_price_per_million: 0.6,
                cache_read_price_per_million: Some(0.075),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4o-2024-05-13".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4o".into(),
                input_price_per_million: 2.5,
                output_price_per_million: 10.0,
                cache_read_price_per_million: Some(1.25),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4-turbo".into(),
                input_price_per_million: 10.0,
                output_price_per_million: 30.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4".into(),
                input_price_per_million: 30.0,
                output_price_per_million: 60.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-3.5-turbo".into(),
                input_price_per_million: 0.5,
                output_price_per_million: 1.5,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "o3-mini".into(),
                input_price_per_million: 1.1,
                output_price_per_million: 4.4,
                cache_read_price_per_million: Some(0.55),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "o3".into(),
                input_price_per_million: 2.0,
                output_price_per_million: 8.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "o4-mini".into(),
                input_price_per_million: 1.1,
                output_price_per_million: 4.4,
                cache_read_price_per_million: Some(0.275),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "text-embedding-3-small".into(),
                input_price_per_million: 0.02,
                output_price_per_million: 0.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "text-embedding-3-large".into(),
                input_price_per_million: 0.13,
                output_price_per_million: 0.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            // Anthropic
            LlmModelPrice {
                model_prefix: "claude-opus-5".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-8".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-7".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-6".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-5".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-1".into(),
                input_price_per_million: 15.0,
                output_price_per_million: 75.0,
                cache_read_price_per_million: Some(1.5),
                cache_write_price_per_million: Some(18.75),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4".into(),
                input_price_per_million: 15.0,
                output_price_per_million: 75.0,
                cache_read_price_per_million: Some(1.5),
                cache_write_price_per_million: Some(18.75),
            },
            LlmModelPrice {
                model_prefix: "claude-sonnet-4-6".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-sonnet-4-5".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-sonnet-4".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-haiku-4-5".into(),
                input_price_per_million: 1.0,
                output_price_per_million: 5.0,
                cache_read_price_per_million: Some(0.1),
                cache_write_price_per_million: Some(1.25),
            },
            LlmModelPrice {
                model_prefix: "claude-3-7-sonnet".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-3-5-sonnet".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-3-5-haiku".into(),
                input_price_per_million: 0.8,
                output_price_per_million: 4.0,
                cache_read_price_per_million: Some(0.08),
                cache_write_price_per_million: Some(1.0),
            },
            // Google Gemini
            LlmModelPrice {
                model_prefix: "gemini-2.5-pro".into(),
                input_price_per_million: 1.25,
                output_price_per_million: 10.0,
                cache_read_price_per_million: Some(0.125),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gemini-2.5-flash".into(),
                input_price_per_million: 0.3,
                output_price_per_million: 2.5,
                cache_read_price_per_million: Some(0.03),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gemini-2.0-flash".into(),
                input_price_per_million: 0.1,
                output_price_per_million: 0.4,
                cache_read_price_per_million: Some(0.025),
                cache_write_price_per_million: None,
            },
            // Meta Llama
            LlmModelPrice {
                model_prefix: "llama-3.3-70b".into(),
                input_price_per_million: 0.72,
                output_price_per_million: 0.72,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "llama-3.1-8b".into(),
                input_price_per_million: 0.22,
                output_price_per_million: 0.22,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
        ]
    })
}

/// LLM model pricing lookup and 17-column GenAI span extractor.
#[derive(Debug, Default)]
pub struct LlmModelPriceService;

impl LlmModelPriceService {
    /// Expands a decorated model ID (`us.anthropic.claude-3-5-sonnet-20241022-v2:0`,
    /// `models/gemini-2.5-pro`, `anthropic/claude-sonnet-4.5`) into normalized
    /// candidates, as Node's `normalizedCandidates` does - except that a
    /// dotted Claude ID is dashed here where Node canonicalizes it with
    /// `ClaudeModelId` (not ported).
    pub fn normalized_candidates(model: &str) -> Vec<String> {
        let norm = js_lowercase_trim(model);
        if norm.is_empty() {
            return Vec::new();
        }
        let mut cands = vec![norm.clone()];
        let last_seg = norm
            .rsplit_once('/')
            .map_or(norm.as_str(), |(_, last)| last);
        if !last_seg.is_empty() {
            push_unique(&mut cands, last_seg.to_string());
        }
        for base in cands.clone() {
            let mut rem = base.as_str();
            while let Some(dot) = rem.find('.').filter(|&dot| dot > 0) {
                if !ROUTING_PREFIX_TOKENS.contains(&&rem[..dot]) {
                    break;
                }
                rem = &rem[dot + 1..];
                if !rem.is_empty() {
                    push_unique(&mut cands, rem.to_string());
                }
            }
        }
        // Normalize dotted Claude 4.x minor version (e.g. `claude-sonnet-4.5` -> `claude-sonnet-4-5`)
        for c in cands.clone() {
            if c.starts_with("claude-") && c.contains('.') {
                push_unique(&mut cands, c.replace('.', "-"));
            }
        }
        cands
    }

    /// Word-boundary & later-version guard for built-in catalog entries:
    /// `"gpt-5"` matches `"gpt-5"` / `"gpt-5-20250807"` but NEVER `"gpt-5.4"` or `"gpt-5-mini"`.
    pub fn builtin_prefix_matches(prefix: &str, candidate: &str) -> bool {
        if prefix.is_empty() || !candidate.starts_with(prefix) {
            return false;
        }
        let rest = &candidate[prefix.len()..];
        if rest.is_empty() {
            return true;
        }
        // Continues the same word? (e.g. "gpt-4" vs "gpt-4o")
        if rest
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        {
            return false;
        }
        // Prefix ends in a digit and rest starts with a minor version `.N` or `-1..99` (not date/0-prefixed)?
        let ends_digit = prefix.as_bytes().last().is_some_and(u8::is_ascii_digit);
        if ends_digit {
            if rest.starts_with('.') && rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
                return false;
            }
            if let Some(after_dash) = rest.strip_prefix('-') {
                let digits_len = after_dash.bytes().take_while(u8::is_ascii_digit).count();
                if (1..=2).contains(&digits_len)
                    && !after_dash.starts_with('0')
                    && after_dash
                        .as_bytes()
                        .get(digits_len)
                        .is_none_or(|b| !b.is_ascii_alphanumeric())
                {
                    return false;
                }
            }
        }
        true
    }

    /// Finds the best price entry across project custom overrides and the
    /// built-in catalog, as Node's `findPriceForModel`: the longest prefix
    /// wins (in UTF-16 units); on equal length, a project override beats a
    /// built-in entry.
    pub fn find_price(model: &str, overrides: &[LlmModelPrice]) -> Option<LlmModelPrice> {
        let overrides = Self::sanitize_overrides(overrides);
        let mut best: Option<(&LlmModelPrice, bool)> = None;
        for cand in Self::normalized_candidates(model) {
            for entry in &overrides {
                if cand.starts_with(&entry.model_prefix)
                    && best.is_none_or(|(b, is_override)| {
                        let (len, best_len) =
                            (utf16_len(&entry.model_prefix), utf16_len(&b.model_prefix));
                        len > best_len || (len == best_len && !is_override)
                    })
                {
                    best = Some((entry, true));
                }
            }
            for entry in builtin_llm_pricing_catalog() {
                if Self::builtin_prefix_matches(&entry.model_prefix, &cand)
                    && best.is_none_or(|(b, _)| {
                        utf16_len(&entry.model_prefix) > utf16_len(&b.model_prefix)
                    })
                {
                    best = Some((entry, false));
                }
            }
        }
        best.map(|(price, _)| price.clone())
    }

    /// Node's `sanitizeOverrides`: an override keeps its prefix, trimmed and
    /// lowercased, and its input and output prices if both are finite and
    /// not negative - and nothing else, so its cached tokens are priced as
    /// input.
    pub(super) fn sanitize_overrides(overrides: &[LlmModelPrice]) -> Vec<LlmModelPrice> {
        let usable = |price: f64| price.is_finite() && price >= 0.0;
        overrides
            .iter()
            .map(|ov| LlmModelPrice {
                model_prefix: js_lowercase_trim(&ov.model_prefix),
                input_price_per_million: ov.input_price_per_million,
                output_price_per_million: ov.output_price_per_million,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            })
            .filter(|ov| {
                !ov.model_prefix.is_empty()
                    && usable(ov.input_price_per_million)
                    && usable(ov.output_price_per_million)
            })
            .collect()
    }

    /// Computes estimated USD cost rounded to 8 decimal places, or `None` if model unknown/0 tokens.
    pub fn compute_cost_usd(
        model: &str,
        input_tokens: i32,
        output_tokens: i32,
        cache_read_tokens: i32,
        cache_write_tokens: i32,
        overrides: &[LlmModelPrice],
    ) -> Option<f64> {
        let cr = cache_read_tokens.max(0) as f64;
        let cw = cache_write_tokens.max(0) as f64;
        let out = output_tokens.max(0) as f64;
        let prompt = (input_tokens.max(0) as f64).max(cr + cw);
        if prompt == 0.0 && out == 0.0 {
            return None;
        }
        let price = Self::find_price(model, overrides)?;
        let uncached = (prompt - cr - cw).max(0.0);
        let cr_rate = price
            .cache_read_price_per_million
            .unwrap_or(price.input_price_per_million);
        let cw_rate = price
            .cache_write_price_per_million
            .unwrap_or(price.input_price_per_million);
        let cost = (uncached * price.input_price_per_million
            + cr * cr_rate
            + cw * cw_rate
            + out * price.output_price_per_million)
            / 1_000_000.0;
        Some((cost * 1e8).round() / 1e8)
    }

    /// Extracts and populates all 17 OTel GenAI LLM columns on `span`.
    pub fn enrich_span(span: &mut SpanItemV3, overrides: &[LlmModelPrice]) {
        let attrs = &span.attributes;

        let raw_system = first_attr(
            attrs,
            &[
                "gen_ai.system",
                "gen_ai.provider.name",
                "llm.system",
                "llm.provider",
            ],
        );
        let operation = first_attr(
            attrs,
            &[
                "gen_ai.operation.name",
                "llm.request.type",
                "openinference.span.kind",
            ],
        );
        let mut req_model = first_attr(
            attrs,
            &[
                "gen_ai.request.model",
                "llm.model_name",
                "llm.request.model",
            ],
        );
        let resp_model = first_attr(attrs, &["gen_ai.response.model", "llm.response.model"]);
        if req_model.is_empty() && !resp_model.is_empty() {
            req_model = resp_model.clone();
        }
        let agent_name = first_attr(attrs, &["gen_ai.agent.name", "agent.name"]);
        let tool_name = first_attr(attrs, &["gen_ai.tool.name", "tool.name"]);

        if !is_llm_span_attributes(attrs) {
            span.is_llm_span = false;
            return;
        }

        let system = normalize_llm_provider(
            &raw_system,
            &[
                attrs
                    .get("server.address")
                    .map(String::as_str)
                    .unwrap_or(""),
                attrs
                    .get("gen_ai.openai.api_base")
                    .map(String::as_str)
                    .unwrap_or(""),
            ],
        );

        // Match Node's `LlmTokenUsageUtil.read` (`packages/Common/Types/Telemetry/LlmTokenUsage.ts`):
        // - Standard OTel GenAI / LLM conventions first.
        // - When the span names its model or provider and carries no convention input/output count,
        //   read Claude Code traces-beta bare usage keys (`input_tokens`, `output_tokens`,
        //   `cache_read_tokens`, `cache_creation_tokens`), whose `input_tokens` excludes cached tokens.
        // - Whenever cached tokens were left out of `input_tokens` (Claude Code keys, or
        //   `cache_read + cache_write > input_count`), add them into `input_tokens`.
        let mut raw_cache_read = first_i32(
            attrs,
            &[
                "gen_ai.usage.cache_read.input_tokens",
                "gen_ai.usage.cache_read_input_tokens",
                "llm.token_count.prompt_details.cache_read",
            ],
        );
        let mut raw_cache_write = first_i32(
            attrs,
            &[
                "gen_ai.usage.cache_write.input_tokens",
                "gen_ai.usage.cache_creation.input_tokens",
                "gen_ai.usage.cache_creation_input_tokens",
                "llm.token_count.prompt_details.cache_write",
            ],
        );
        let mut raw_input = first_i32(
            attrs,
            &[
                "gen_ai.usage.input_tokens",
                "gen_ai.usage.prompt_tokens",
                "llm.token_count.prompt",
                "llm.usage.prompt_tokens",
            ],
        );
        let mut raw_output = first_i32(
            attrs,
            &[
                "gen_ai.usage.output_tokens",
                "gen_ai.usage.completion_tokens",
                "llm.token_count.completion",
                "llm.usage.completion_tokens",
            ],
        );
        let reported_total = first_i32(
            attrs,
            &[
                "gen_ai.usage.total_tokens",
                "llm.token_count.total",
                "llm.usage.total_tokens",
            ],
        );

        let names_model_or_provider =
            !raw_system.is_empty() || !req_model.is_empty() || !resp_model.is_empty();
        let mut cached_tokens_apart = false;
        if names_model_or_provider
            && raw_input.unwrap_or(0).max(0) == 0
            && raw_output.unwrap_or(0).max(0) == 0
        {
            let cc_input = first_i32(attrs, &["input_tokens"]);
            let cc_output = first_i32(attrs, &["output_tokens"]);
            let cc_cache_read = first_i32(attrs, &["cache_read_tokens"]);
            let cc_cache_write = first_i32(attrs, &["cache_creation_tokens"]);
            if cc_input.is_some()
                || cc_output.is_some()
                || cc_cache_read.is_some()
                || cc_cache_write.is_some()
            {
                raw_input = cc_input.or(raw_input);
                raw_output = cc_output.or(raw_output);
                raw_cache_read = cc_cache_read;
                raw_cache_write = cc_cache_write;
                cached_tokens_apart = true;
            }
        }

        let input_count = raw_input.unwrap_or(0).max(0);
        let output_tokens = raw_output.unwrap_or(0).max(0);
        let raw_cr = raw_cache_read.unwrap_or(0).max(0);
        let raw_cw = raw_cache_write.unwrap_or(0).max(0);
        let cached_tokens = raw_cr.saturating_add(raw_cw);
        if cached_tokens > input_count {
            cached_tokens_apart = true;
        }
        let input_tokens = if cached_tokens_apart {
            input_count.saturating_add(cached_tokens)
        } else {
            input_count
        };
        let cache_read = raw_cr.min(input_tokens);
        let cache_write = raw_cw.min(input_tokens.saturating_sub(cache_read));
        let derived_total = input_tokens.saturating_add(output_tokens);
        let total_count = reported_total.unwrap_or(0).max(0);
        let total_tokens = if total_count > 0 {
            if cached_tokens_apart {
                total_count.max(derived_total)
            } else {
                total_count
            }
        } else {
            derived_total
        };

        let reported_cost = first_f64(
            attrs,
            &[
                "gen_ai.usage.cost",
                "gen_ai.usage.cost_usd",
                "gen_ai.usage.total_cost",
                "llm.usage.total_cost",
                "gen_ai.cost.total_cost",
                "litellm.cost.total",
            ],
        );

        let model_for_pricing = if !resp_model.is_empty() {
            resp_model.as_str()
        } else {
            req_model.as_str()
        };
        let cost = match reported_cost {
            Some(c) if c.is_finite() && c >= 0.0 => c,
            _ => Self::compute_cost_usd(
                model_for_pricing,
                input_tokens,
                output_tokens,
                cache_read,
                cache_write,
                overrides,
            )
            .unwrap_or(0.0),
        };

        let conversation_id = first_attr(attrs, &LLM_CONVERSATION_ID_ATTRIBUTE_KEYS);
        // Employee identity ONLY (never gen_ai.user / llm.user / end_user_id!)
        let user_id = first_attr(
            attrs,
            &[
                "user.id",
                "enduser.id",
                "litellm.metadata.user_api_key_user_id",
                "metadata.user_api_key_user_id",
                "traceloop.association.properties.user_id",
                "langfuse.user.id",
                "resource.user.id",
                "resource.enduser.id",
            ],
        );
        let user_email = first_attr(
            attrs,
            &[
                "user.email",
                "litellm.metadata.user_api_key_user_email",
                "metadata.user_api_key_user_email",
                "resource.user.email",
            ],
        );
        let team = first_attr(
            attrs,
            &[
                "team.id",
                "team.name",
                "cost_center",
                "litellm.metadata.user_api_key_team_alias",
                "metadata.user_api_key_team_alias",
                "resource.team.id",
                "resource.team.name",
                "resource.cost_center",
            ],
        );

        let call_kind =
            classify_llm_call_kind(&operation, model_for_pricing, &tool_name, &agent_name);

        let mut issues = Vec::new();
        let failed = span.status_code == Some(2)
            || attrs.contains_key("error.type")
            || attrs
                .get("gen_ai.response.finish_reasons")
                .is_some_and(|r| r.to_ascii_lowercase().contains("error"));
        if failed {
            issues.push("failed".to_string());
        }
        if attrs
            .get("gen_ai.response.finish_reasons")
            .is_some_and(|r| r.to_ascii_lowercase().contains("length"))
        {
            issues.push("truncated".to_string());
        }

        let user_preview = extract_user_message_preview(attrs);

        span.is_llm_span = true;
        span.llm_system = (!system.is_empty()).then_some(system);
        span.llm_operation = (!operation.is_empty()).then_some(operation);
        span.llm_request_model = (!req_model.is_empty()).then_some(req_model);
        span.llm_response_model = (!resp_model.is_empty()).then_some(resp_model);
        span.llm_agent_name = (!agent_name.is_empty()).then_some(agent_name);
        span.llm_tool_name = (!tool_name.is_empty()).then_some(tool_name);
        span.llm_input_tokens = input_tokens;
        span.llm_output_tokens = output_tokens;
        span.llm_total_tokens = total_tokens;
        span.llm_cost = cost;
        span.llm_conversation_id = conversation_id;
        span.llm_user_id = (!user_id.is_empty()).then_some(user_id);
        span.llm_user_email = (!user_email.is_empty()).then_some(user_email);
        span.llm_team = (!team.is_empty()).then_some(team);
        span.llm_call_kind = call_kind.to_string();
        span.llm_issues = issues;
        span.llm_user_message_preview = user_preview;
    }
}

/// Whether a span's attributes say it is an AI call: an attribute of an AI namespace, or a
/// provider, a model, an operation, an agent or a tool named.
pub(super) fn is_llm_span_attributes(attrs: &BTreeMap<String, String>) -> bool {
    let has_llm_namespace = attrs.keys().any(|k| {
        k.starts_with("gen_ai.")
            || k.starts_with("llm.")
            || k.starts_with("traceloop.")
            || k.starts_with("openinference.")
    });
    let named = |keys: &[&str]| !first_attr(attrs, keys).is_empty();
    has_llm_namespace
        || named(&[
            "gen_ai.system",
            "gen_ai.provider.name",
            "llm.system",
            "llm.provider",
        ])
        || named(&[
            "gen_ai.request.model",
            "llm.model_name",
            "llm.request.model",
            "gen_ai.response.model",
            "llm.response.model",
        ])
        || named(&[
            "gen_ai.operation.name",
            "llm.request.type",
            "openinference.span.kind",
        ])
        || named(&["gen_ai.agent.name", "agent.name"])
        || named(&["gen_ai.tool.name", "tool.name"])
}

/// An AI call's conversation id, as [`LlmModelPriceService::enrich_span`] reads it once the span
/// is scrubbed; none for a span that is no AI call.
pub(super) fn llm_conversation_id_of(attrs: &BTreeMap<String, String>) -> String {
    if !is_llm_span_attributes(attrs) {
        return String::new();
    }
    first_attr(attrs, &LLM_CONVERSATION_ID_ATTRIBUTE_KEYS)
}

pub(super) fn first_attr(attrs: &BTreeMap<String, String>, keys: &[&str]) -> String {
    for &k in keys {
        if let Some(v) = attrs.get(k) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

pub(super) fn first_i32(attrs: &BTreeMap<String, String>, keys: &[&str]) -> Option<i32> {
    for &k in keys {
        if let Some(v) = attrs.get(k) {
            if let Ok(n) = v.trim().parse::<f64>() {
                if n.is_finite() {
                    return Some(n.clamp(0.0, f64::from(i32::MAX)) as i32);
                }
            }
        }
    }
    None
}

pub(super) fn first_f64(attrs: &BTreeMap<String, String>, keys: &[&str]) -> Option<f64> {
    for &k in keys {
        if let Some(v) = attrs.get(k) {
            if let Ok(n) = v.trim().parse::<f64>() {
                if n.is_finite() {
                    return Some(n);
                }
            }
        }
    }
    None
}

pub(super) fn normalize_llm_provider(reported: &str, addresses: &[&str]) -> String {
    let lower = reported.trim().to_ascii_lowercase();
    for addr in addresses {
        let a = addr.to_ascii_lowercase();
        if a.contains(".openai.azure.com") || a.contains(".services.ai.azure.com") {
            return "azure.ai.openai".to_string();
        }
    }
    match lower.as_str() {
        "az.ai.openai" | "azure_openai" => "azure.ai.openai".to_string(),
        "bedrock" | "aws_bedrock" => "aws.bedrock".to_string(),
        "vertex" | "vertex_ai" | "google_vertex" => "gcp.vertex_ai".to_string(),
        other => other.to_string(),
    }
}

pub(super) fn classify_llm_call_kind(
    operation: &str,
    model: &str,
    tool_name: &str,
    agent_name: &str,
) -> &'static str {
    let op = operation.trim().to_ascii_lowercase();
    if !tool_name.is_empty() || op.contains("tool") {
        "tool"
    } else if op.contains("embed") || model.to_ascii_lowercase().contains("embedding") {
        "embedding"
    } else if op.contains("retriev") {
        "retrieval"
    } else if !agent_name.is_empty() || op.contains("agent") {
        "agent"
    } else if matches!(
        op.as_str(),
        "chat" | "text_completion" | "generate_content" | "completion" | "llm"
    ) || !model.is_empty()
    {
        "answer"
    } else {
        "other"
    }
}

pub(super) fn extract_message_text(msg: &serde_json::Value) -> Option<String> {
    if let Some(s) = msg.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(obj) = msg.as_object() {
        if let Some(content) = obj.get("content") {
            if let Some(s) = content.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
            if let Some(arr) = content.as_array() {
                let mut texts = Vec::new();
                for part in arr {
                    if let Some(t) = part
                        .get("content")
                        .or_else(|| part.get("text"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        texts.push(t);
                    }
                }
                if !texts.is_empty() {
                    return Some(texts.join(" "));
                }
            }
        }
        if let Some(parts) = obj.get("parts").and_then(serde_json::Value::as_array) {
            let mut texts = Vec::new();
            for part in parts {
                let is_text = part
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .map(|t| t.eq_ignore_ascii_case("text"))
                    .unwrap_or(true);
                if !is_text {
                    continue;
                }
                if let Some(t) = part
                    .get("content")
                    .or_else(|| part.get("text"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    texts.push(t);
                }
            }
            if !texts.is_empty() {
                return Some(texts.join(" "));
            }
        }
    }
    None
}

pub(super) fn extract_user_message_from_json(raw: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let messages = parsed.as_array()?;
    let mut fallback: Option<String> = None;
    for msg in messages {
        let role = msg
            .get("role")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if let Some(text) = extract_message_text(msg) {
            if role.eq_ignore_ascii_case("user") || role.eq_ignore_ascii_case("human") {
                return Some(text);
            }
            if fallback.is_none() && !role.eq_ignore_ascii_case("system") {
                fallback = Some(text);
            }
        }
    }
    fallback
}

pub(super) fn extract_user_message_preview(attrs: &BTreeMap<String, String>) -> String {
    let mut raw = String::new();
    // Prefer an explicit user-role indexed prompt (gen_ai.prompt.<n>.{role,content}).
    for idx in 0..8 {
        let content_key = format!("gen_ai.prompt.{idx}.content");
        if let Some(content) = attrs.get(&content_key).map(String::as_str).map(str::trim) {
            if content.is_empty() {
                continue;
            }
            let role_key = format!("gen_ai.prompt.{idx}.role");
            let role = attrs.get(&role_key).map(String::as_str).unwrap_or("");
            if role.eq_ignore_ascii_case("user") || role.eq_ignore_ascii_case("human") {
                raw = content.to_string();
                break;
            }
        }
    }
    if raw.is_empty() {
        if let Some(input_msgs) = attrs.get("gen_ai.input.messages") {
            if let Some(extracted) = extract_user_message_from_json(input_msgs) {
                raw = extracted;
            }
        }
    }
    if raw.is_empty() {
        raw = first_attr(
            attrs,
            &[
                "gen_ai.prompt.0.content",
                "gen_ai.input.messages",
                "llm.prompts.0.content",
            ],
        );
    }
    if raw.is_empty() {
        return String::new();
    }
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    clean.chars().take(LLM_USER_MESSAGE_PREVIEW_LEN).collect()
}
