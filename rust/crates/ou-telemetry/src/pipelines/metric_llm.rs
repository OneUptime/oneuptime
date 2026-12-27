//! MetricPipelineRuleService and LLM pricing / GenAI span enrichment.

use super::room_for_rules::{bytes_of_attributes, RoomForRules, LONGEST_FOR_A_RECORD};
use super::*;
use crate::llm_calls::{
    issues_of_row, llm_provider_of_call, IssuesOfRow, LlmCallKind, TEAM_KEYS, TEAM_NAME_KEYS,
    TOOL_NAME_KEYS, USER_EMAIL_KEYS, USER_ID_KEYS,
};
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
    /// Rename the metric called `rename_from_key` (forbids reserved OneUptime prefixes!).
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
    /// The name `RenameMetric` takes, in any case, or the key `RenameAttribute` takes.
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

impl MetricPipelineRule {
    /// What a `RenameMetric` rule calls a metric its filters match, where it renames it.
    ///
    /// It renames the metric it names and no other. One saved without that name renames what its
    /// filters match, and nothing when it has none: every metric would get the same name, and
    /// what each was called is kept nowhere.
    fn new_name_of(&self, metric_name: &str) -> Option<&str> {
        let new_name = entered(self.rename_to_key.as_deref())?;
        let is_renamed = match entered(self.rename_from_key.as_deref()) {
            Some(name) => is_same_metric_name(metric_name, name),
            None => !self.filters.is_empty(),
        };
        is_renamed.then_some(new_name)
    }
}

/// What a person entered in a box of a rule, without the blanks around it: nothing for an empty
/// one.
fn entered(text: Option<&str>) -> Option<&str> {
    text.map(trim_js).filter(|text| !text.is_empty())
}

/// Whether two names are of one metric: ingest writes a name in lower case, whatever case it was
/// sent in, and people type it as they sent it.
fn is_same_metric_name(stored: &str, typed: &str) -> bool {
    if stored.is_ascii() && typed.is_ascii() {
        stored.eq_ignore_ascii_case(typed)
    } else {
        stored.to_lowercase() == typed.to_lowercase()
    }
}

/// Whether a metric's name begins with a prefix only OneUptime itself uses, in any case and with
/// or without blanks around it.
pub fn is_reserved_metric_name(metric_name: &str) -> bool {
    let name = metric_name.to_lowercase();
    let name = trim_js(&name);
    RESERVED_METRIC_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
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
        Self::apply_rules_within(LONGEST_FOR_A_RECORD, row, all_rules, &mut random_unit_fn)
    }

    pub(super) fn apply_rules_within(
        longest: Duration,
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
        let mut room = RoomForRules::for_up_to(longest, bytes_of_attributes(&row.attributes));
        for rule in service_rules.into_iter().chain(project_rules) {
            row = Self::apply_one(row, rule, &mut dirty_keys, &mut room, random_unit_fn)?;
        }
        room.say(&row.project_id);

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

    fn apply_one(
        mut row: MetricItemV3,
        rule: &MetricPipelineRule,
        dirty_keys: &mut bool,
        room: &mut RoomForRules,
        random_unit_fn: &mut dyn FnMut() -> f64,
    ) -> Option<MetricItemV3> {
        let is_matched = Self::matches_rule(&row, rule, room);
        if !room.has_time() {
            return Some(row);
        }
        if !is_matched {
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
                if let Some(new_name) = rule.new_name_of(&row.name) {
                    row.name = new_name.to_string();
                }
                Some(row)
            }
            MetricPipelineRuleType::RenameAttribute => {
                if let (Some(from), Some(to)) = (
                    entered(rule.rename_from_key.as_deref()),
                    entered(rule.rename_to_key.as_deref()),
                ) {
                    let named = attribute_named(&row.attributes, from);
                    let held = named.map(|(held, _)| held.clone());
                    // One that is renamed to its own key stays.
                    let held = held.filter(|held| held != to);
                    if let Some(value) = held.and_then(|held| row.attributes.remove(&held)) {
                        row.attributes.insert(to.to_string(), value);
                        *dirty_keys = true;
                    }
                }
                Some(row)
            }
            MetricPipelineRuleType::AddAttribute => {
                if let Some(key) = entered(rule.add_attribute_key.as_deref()) {
                    let value = rule.add_attribute_value.as_deref().unwrap_or_default();
                    room.write(&mut row.attributes, &[key], value, true);
                    *dirty_keys = true;
                }
                Some(row)
            }
            MetricPipelineRuleType::RemoveAttribute => {
                let named = entered(rule.add_attribute_key.as_deref());
                for key in named.into_iter().flat_map(attribute_keys) {
                    *dirty_keys |= row.attributes.remove(&key).is_some();
                }
                Some(row)
            }
            MetricPipelineRuleType::RedactAttribute => {
                let replacement = rule.redact_replacement.as_deref();
                let replacement = replacement
                    .filter(|text| !text.is_empty())
                    .unwrap_or(SCRUB_REDACTED_TEXT);
                let named = entered(rule.add_attribute_key.as_deref());
                for key in named.into_iter().flat_map(attribute_keys) {
                    if let Some(value) = row.attributes.get_mut(&key) {
                        *value = replacement.to_string();
                    }
                }
                Some(row)
            }
        }
    }

    /// Whether a rule is for `row`, which says nothing once there is no time to read it.
    fn matches_rule(
        row: &MetricItemV3,
        rule: &MetricPipelineRule,
        room: &mut RoomForRules,
    ) -> bool {
        if rule.filters.is_empty() {
            return true;
        }
        let holds =
            |f: &MetricRuleFilter| room.has_time() && Self::eval_condition(row, f, rule.rule_type);
        match rule.filter_condition {
            MetricFilterCombinator::All => rule.filters.iter().all(holds),
            MetricFilterCombinator::Any => rule.filters.iter().any(holds),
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
                let Some(key) = entered(filter.attribute_key.as_deref()) else {
                    return false;
                };
                let value = attribute_named(&row.attributes, key).map(|(_, value)| value);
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

/// The built-in scrub pattern a Matches Pattern Type filter names (`METRIC_FILTER_PATTERN_TYPES`):
/// those that find a value's own shape. Any other name is none, and the filter never matches.
pub(crate) fn metric_filter_pattern_type(name: &str) -> Option<ScrubPatternType> {
    Some(match name {
        "email" => ScrubPatternType::Email,
        "creditCard" => ScrubPatternType::CreditCard,
        "ssn" => ScrubPatternType::Ssn,
        "phoneNumber" => ScrubPatternType::PhoneNumber,
        "ipAddress" => ScrubPatternType::IpAddress,
        "postalCode" => ScrubPatternType::PostalCode,
        "coordinates" => ScrubPatternType::Coordinates,
        _ => return None,
    })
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
    let Some(pattern_type) = metric_filter_pattern_type(pattern_type) else {
        return false;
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
// 7. 17-Column OTel GenAI Span Extraction
// ============================================================================

impl LlmModelPriceService {
    /// Fills the AI columns of `span` from what its instrumentation sent, once, before scrub
    /// rules and pipelines can change its texts: what a call did and what went wrong with its
    /// answer are read off the call itself. The preview of the question is not among them, since
    /// it repeats a text (see [`TracePipelineService::process_span`]).
    pub fn enrich_span(span: &mut SpanItemV3, overrides: &[LlmModelPrice]) {
        span.is_llm_span = is_llm_span_attributes(&span.attributes);
        if !span.is_llm_span {
            return;
        }
        let attrs = &span.attributes;
        let raw_system = first_attr(attrs, &LLM_SYSTEM_KEYS);
        let address = |key: &str| attrs.get(key).map(String::as_str).unwrap_or_default();
        let system = llm_provider_of_call(
            &raw_system,
            &[address("server.address"), address("gen_ai.openai.api_base")],
        );
        let operation = first_attr(
            attrs,
            &[
                "gen_ai.operation.name",
                "llm.request.type",
                "openinference.span.kind",
            ],
        );
        let resp_model = first_attr(attrs, &["gen_ai.response.model", "llm.response.model"]);
        let mut req_model = first_attr(
            attrs,
            &[
                "gen_ai.request.model",
                "llm.model_name",
                "llm.request.model",
            ],
        );
        if req_model.is_empty() {
            req_model.clone_from(&resp_model);
        }
        let agent_name = first_attr(attrs, &["gen_ai.agent.name", "agent.name"]);
        let tool_name = first_attr(attrs, TOOL_NAME_KEYS);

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
        // The count as the span has it: one it leaves out is not a zero.
        let mut reported_output = first_f64(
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

        let names_model_or_provider = !raw_system.is_empty() || !req_model.is_empty();
        let mut cached_tokens_apart = false;
        if names_model_or_provider
            && raw_input.unwrap_or(0).max(0) == 0
            && token_count(reported_output) == 0
        {
            let cc_input = first_i32(attrs, &["input_tokens"]);
            let cc_output = first_f64(attrs, &["output_tokens"]);
            let cc_cache_read = first_i32(attrs, &["cache_read_tokens"]);
            let cc_cache_write = first_i32(attrs, &["cache_creation_tokens"]);
            if cc_input.is_some()
                || cc_output.is_some()
                || cc_cache_read.is_some()
                || cc_cache_write.is_some()
            {
                raw_input = cc_input.or(raw_input);
                reported_output = cc_output.or(reported_output);
                raw_cache_read = cc_cache_read;
                raw_cache_write = cc_cache_write;
                cached_tokens_apart = true;
            }
        }

        let input_count = raw_input.unwrap_or(0).max(0);
        let output_tokens = token_count(reported_output);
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

        let kind = LlmCallKind::infer(&operation, &req_model, &tool_name, &agent_name);
        let IssuesOfRow {
            issues,
            failed_without_status,
        } = issues_of_row(span, kind, reported_output);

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
        span.llm_call_kind = kind.as_str().to_string();
        span.llm_issues = issues
            .into_iter()
            .map(|issue| issue.as_str().to_string())
            .collect();
        span.llm_failed_without_status = failed_without_status;
        copy_llm_identity(span);
    }
}

/// Fills the columns that say whose AI call it is, its conversation, the person and the team,
/// from the span's attributes. The scrub rules fill them again from what they leave of those: a
/// person they hide is hidden in the columns too.
pub(super) fn copy_llm_identity(span: &mut SpanItemV3) {
    let attrs = &span.attributes;
    let conversation_id = first_attr(attrs, &LLM_CONVERSATION_ID_ATTRIBUTE_KEYS);
    let user_id = first_attr_of_call(attrs, USER_ID_KEYS);
    let user_email = first_attr_of_call(attrs, USER_EMAIL_KEYS);
    let team =
        first_attr_of_call(attrs, TEAM_KEYS).or_else(|| first_attr_of_call(attrs, TEAM_NAME_KEYS));
    span.llm_conversation_id = conversation_id;
    span.llm_user_id = user_id;
    span.llm_user_email = user_email;
    span.llm_team = team;
}

/// The first of `keys` that a call carries, else the first its resource does: a coding agent says
/// whose it is in `OTEL_RESOURCE_ATTRIBUTES`, which arrive as `resource.team.id`.
fn first_attr_of_call(attrs: &BTreeMap<String, String>, keys: &[&str]) -> Option<String> {
    let of_call = first_attr(attrs, keys);
    if !of_call.is_empty() {
        return Some(of_call);
    }
    keys.iter()
        .map(|key| first_attr(attrs, &[&format!("resource.{key}")]))
        .find(|of_resource| !of_resource.is_empty())
}

/// The provider, as the conventions, OpenLLMetry and OpenInference name it.
const LLM_SYSTEM_KEYS: [&str; 4] = [
    "gen_ai.system",
    "gen_ai.provider.name",
    "llm.system",
    "llm.provider",
];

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
        || named(&LLM_SYSTEM_KEYS)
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
        || named(TOOL_NAME_KEYS)
}

/// An AI call's conversation id, as [`copy_llm_identity`] reads it; none for a span that is no
/// AI call.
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

/// A count as a token column holds it: a whole number from 0 to the largest `Int32`.
fn token_count(reported: Option<f64>) -> i32 {
    reported.map_or(0, |count| count.clamp(0.0, f64::from(i32::MAX)) as i32)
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
