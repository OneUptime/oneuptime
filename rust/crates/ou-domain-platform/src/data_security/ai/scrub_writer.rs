//! OneUptime AI's scrub rule writer for telemetry findings Scrub It cannot cover (Node's
//! `Types/DataSecurity/ScrubRuleWriterPlace.ts`, `Server/Utils/AI/DataSecurity/ScrubRuleWriter.ts`,
//! and `buildWriteScrubRulesPrompt` in `DataSecurityAiInput.ts` at `9d77202ce4e`).
//!
//! Never sends a raw telemetry value: only names, attribute keys, neighbour attribute keys, and
//! value shapes (`a` / `A` / `9`), through [`super::call::ask_within`] with strict parsing and regex
//! safety checks. Every rule it returns is only a candidate; ClickHouse verification proves it
//! before anything is offered.

use super::call::{ask_within, picked_provider, CallRequest, Feature, ForRules, RunBounds};
use super::data::Data;
use super::facts::sha256_hex;
use super::input::{customer_text, Marks, Prompt, MAX_WORD_LENGTH};
use super::strict_answer::{read_strict_answer, Shape, WhenTooLong};
use crate::data_security::telemetry::scrub_proof::{
    fields_to_scrub_of_target, scrub_action_of_category, ScrubRuleCandidate, ScrubRuleSource,
};
use crate::data_security::telemetry_scrub_target::{ScrubRuleSignal, ScrubTarget};
use ou_ai::run_queue::{INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use ou_ai::ProjectLlm;
use ou_data_classifier::unplaced_fields::{
    MAX_FIELD_NEIGHBOURS, MAX_FIELD_SHAPES, MAX_NEIGHBOUR_LENGTH, MAX_UNPLACED_LOCATION_LENGTH,
};
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_model_hooks::linear_pattern::check_scrub_rule_custom_regex;
use ou_telemetry::pipelines::compared_scrub_rule_key;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// Maximum places sent to OneUptime AI in one call (`MAX_SCRUB_RULE_WRITER_PLACES`).
pub const MAX_SCRUB_RULE_WRITER_PLACES: usize = 20;
/// Maximum tokens for a scrub rule writer call (`SCRUB_RULE_WRITER_MAX_TOKENS`).
pub const SCRUB_RULE_WRITER_MAX_TOKENS: u32 = 2500;
/// Temperature for a scrub rule writer call (`SCRUB_RULE_WRITER_TEMPERATURE`).
pub const SCRUB_RULE_WRITER_TEMPERATURE: f64 = 0.0;
/// Timeout in ms for a scrub rule writer call (`SCRUB_RULE_WRITER_TIMEOUT_IN_MS`), on a provider
/// without a Response Timeout.
const SCRUB_RULE_WRITER_TIMEOUT_IN_MS: u64 = 90_000;
/// Maximum custom regex length (`MAX_PATTERN_LENGTH`).
const MAX_PATTERN_LENGTH: usize = 500;
/// Maximum attribute key length (`MAX_SCRUB_RULE_KEY_LENGTH`).
const MAX_SCRUB_RULE_KEY_LENGTH: usize = 256;

/// Exact prompt instructions (`SCRUB_RULE_WRITER_INSTRUCTIONS`).
pub const SCRUB_RULE_WRITER_INSTRUCTIONS: &str = concat!(
    "You write scrub rules for OneUptime Data Security. A scrub rule hides sensitive data in a service's logs or traces before they are stored.\n",
    "Each place in the data is one finding: a data type found at a location of one service's logs or traces, with the names of the attributes beside it and the shapes of its values - every letter written as a (lower case) or A (upper case), every digit as 9, every other character as it is. It never holds a value.\n",
    "For each place, write the narrowest rule that hides that data type there and nothing else. Answer with one JSON object and nothing else: {\"rules\":[{\"ref\":\"P1\",\"kind\":\"pattern\",\"pattern\":\"\\\\bCUST-\\\\d{6}\\\\b\"},{\"ref\":\"P2\",\"kind\":\"keys\",\"keys\":[\"customer_name\"]}]}.\n",
    "kind \"pattern\": a JavaScript regular expression without slashes or flags, matched with its case, that matches the data type's values as their shapes show them and no other text. Prefer anchors and exact counts: \\\\b, fixed prefixes, {6} rather than +. Use a pattern when the data has a shape of its own.\n",
    "kind \"keys\": hide the whole value of the place's own attribute, given in key. Use it when the data has no shape a pattern can tell apart, such as a person's name, and only for a place that has a key.\n",
    "A rule is proven on the records it was written for before anyone relies on it: one that also changes other values there is never used. Leave a place out when you cannot write a rule for it."
);

/// Reason detail codes when no rules were written (`SCRUB_RULE_WRITER_NOTHING`).
pub mod nothing {
    pub const NO_PLACE: &str = "no-place-to-write-for";
    pub const NO_PROVIDER: &str = "no-llm-provider";
    pub const NO_CREDITS: &str = "no-ai-credits";
    pub const DAILY_LIMIT: &str = "ai-daily-limit-reached";
    pub const CALL_FAILED: &str = "could-not-ask";
    pub const UNREADABLE: &str = "answer-not-read";
}

/// One value shape and its share (`ScrubRuleWriterShape`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScrubRuleWriterShape {
    pub shape: String,
    pub share: f64,
}

/// One finding place described for the scrub rule writer (`ScrubRuleWriterPlace`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScrubRuleWriterPlace {
    pub reference: String,
    pub data_type_id: String,
    pub data_type_name: String,
    pub category: String,
    pub found_by: &'static str,
    pub signal: ScrubRuleSignal,
    pub location: String,
    pub attribute_key: Option<String>,
    pub location_kind: String,
    pub neighbours: Vec<String>,
    pub shapes: Vec<ScrubRuleWriterShape>,
    pub value_count: usize,
    pub average_length: f64,
}

/// Kind of rule OneUptime AI wrote (`ScrubRuleWriterRuleKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrubRuleWriterRuleKind {
    Pattern,
    Keys,
}

impl ScrubRuleWriterRuleKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pattern => "pattern",
            Self::Keys => "keys",
        }
    }
}

/// One validated rule written by OneUptime AI for a place (`ScrubRuleWriterRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubRuleWriterRule {
    pub reference: String,
    pub kind: ScrubRuleWriterRuleKind,
    pub pattern: Option<String>,
    pub keys: Option<Vec<String>>,
}

/// Outcome of calling [`write_scrub_rules`] (`ScrubRuleWriterOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrubRuleWriterOutcome {
    Written(Vec<ScrubRuleWriterRule>),
    Nothing(&'static str),
}

/// One place encoded as prompt data (`scrubRulePlaceFacts`).
fn scrub_rule_place_facts(place: &ScrubRuleWriterPlace, index: usize, marks: &mut Marks) -> Data {
    let path = format!("places[{index}]");
    let data_type = Data::List(vec![
        Data::text(utf16_prefix(&place.data_type_id, MAX_WORD_LENGTH)),
        Data::text(customer_text(
            Some(&place.data_type_name),
            MAX_WORD_LENGTH,
            &format!("{path}.dataType"),
            marks,
        )),
    ]);
    let neighbours: Vec<Data> = place
        .neighbours
        .iter()
        .take(MAX_FIELD_NEIGHBOURS)
        .enumerate()
        .map(|(n, name)| {
            Data::text(customer_text(
                Some(name),
                MAX_NEIGHBOUR_LENGTH,
                &format!("{path}.neighbours[{n}]"),
                marks,
            ))
        })
        .collect();
    let shapes: Vec<Data> = place
        .shapes
        .iter()
        .take(MAX_FIELD_SHAPES)
        .map(|s| Data::List(vec![Data::text(&s.shape), Data::Number(s.share)]))
        .collect();
    let key = place
        .attribute_key
        .as_deref()
        .map(|k| {
            customer_text(
                Some(k),
                MAX_UNPLACED_LOCATION_LENGTH,
                &format!("{path}.key"),
                marks,
            )
        })
        .unwrap_or_default();
    let signal_str = match place.signal {
        ScrubRuleSignal::Log => "log",
        ScrubRuleSignal::Trace => "trace",
        ScrubRuleSignal::Metric => "metric",
    };
    #[allow(clippy::cast_precision_loss)]
    let values_num = Data::Number(place.value_count as f64);
    Data::without_empty(vec![
        ("ref", Some(Data::text(utf16_prefix(&place.reference, 10)))),
        ("dataType", Some(data_type)),
        (
            "category",
            Some(Data::text(utf16_prefix(&place.category, MAX_WORD_LENGTH))),
        ),
        ("foundBy", Some(Data::text(place.found_by))),
        ("signal", Some(Data::text(signal_str))),
        (
            "location",
            Some(Data::text(customer_text(
                Some(&place.location),
                MAX_UNPLACED_LOCATION_LENGTH,
                &format!("{path}.location"),
                marks,
            ))),
        ),
        ("key", Some(Data::text(key))),
        (
            "kind",
            Some(Data::text(customer_text(
                Some(&place.location_kind),
                MAX_WORD_LENGTH,
                &format!("{path}.kind"),
                marks,
            ))),
        ),
        ("neighbours", Some(Data::List(neighbours))),
        ("shapes", Some(Data::List(shapes))),
        ("values", Some(values_num)),
        ("averageLength", Some(Data::Number(place.average_length))),
    ])
}

/// Builds the prompt for [`write_scrub_rules`] (`buildWriteScrubRulesPrompt`).
pub fn build_scrub_rule_writer_prompt(places: &[ScrubRuleWriterPlace]) -> Prompt {
    let mut marks = Marks::default();
    let items: Vec<Data> = places
        .iter()
        .take(MAX_SCRUB_RULE_WRITER_PLACES)
        .enumerate()
        .map(|(index, place)| scrub_rule_place_facts(place, index, &mut marks))
        .collect();
    Prompt::new(
        SCRUB_RULE_WRITER_INSTRUCTIONS,
        Data::object(vec![("places", Data::List(items))]),
        &marks,
    )
}

/// Strict answer shape (`SCRUB_RULE_WRITER_ANSWER_SHAPE`).
fn answer_shape() -> Shape {
    const KINDS: &[&str] = &["pattern", "keys"];
    Shape::Object(vec![(
        "rules",
        Shape::List {
            of: Box::new(Shape::Object(vec![
                (
                    "ref",
                    Shape::Text {
                        max_length: 10,
                        when_too_long: WhenTooLong::Refuse,
                        is_one_line: true,
                        one_of: None,
                    },
                ),
                (
                    "kind",
                    Shape::Text {
                        max_length: 10,
                        when_too_long: WhenTooLong::Refuse,
                        is_one_line: true,
                        one_of: Some(KINDS),
                    },
                ),
                (
                    "pattern",
                    Shape::Optional(Box::new(Shape::Text {
                        max_length: MAX_PATTERN_LENGTH,
                        when_too_long: WhenTooLong::Refuse,
                        is_one_line: false,
                        one_of: None,
                    })),
                ),
                (
                    "keys",
                    Shape::Optional(Box::new(Shape::List {
                        of: Box::new(Shape::Text {
                            max_length: MAX_SCRUB_RULE_KEY_LENGTH,
                            when_too_long: WhenTooLong::Refuse,
                            is_one_line: true,
                            one_of: None,
                        }),
                        max_items: 5,
                        refuses_wrong_item: false,
                    })),
                ),
            ])),
            max_items: MAX_SCRUB_RULE_WRITER_PLACES * 2,
            refuses_wrong_item: false,
        },
    )])
}

struct RawWrittenRule {
    kind: String,
    pattern: Option<String>,
    keys: Option<Vec<String>>,
}

/// Validates and bounds written rules to a place (`keepRulesOfPlace`).
fn keep_rules_of_place(
    place: &ScrubRuleWriterPlace,
    written: &[RawWrittenRule],
) -> Vec<ScrubRuleWriterRule> {
    let mut rules = Vec::new();
    let mut seen: HashSet<ScrubRuleWriterRuleKind> = HashSet::new();

    for rule in written {
        if rule.kind == "pattern" {
            if seen.contains(&ScrubRuleWriterRuleKind::Pattern) {
                continue;
            }
            let pattern = js_trim(rule.pattern.as_deref().unwrap_or_default());
            if pattern.is_empty() || check_scrub_rule_custom_regex(Some(pattern)).is_some() {
                continue;
            }
            seen.insert(ScrubRuleWriterRuleKind::Pattern);
            rules.push(ScrubRuleWriterRule {
                reference: place.reference.clone(),
                kind: ScrubRuleWriterRuleKind::Pattern,
                pattern: Some(pattern.to_string()),
                keys: None,
            });
            continue;
        }
        if rule.kind != "keys" || seen.contains(&ScrubRuleWriterRuleKind::Keys) {
            continue;
        }
        let Some(own_raw) = place.attribute_key.as_deref() else {
            continue;
        };
        let own = compared_scrub_rule_key(own_raw);
        if own.is_empty() {
            continue;
        }
        let matches_own = rule
            .keys
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|k| compared_scrub_rule_key(k) == own);
        if !matches_own {
            continue;
        }
        seen.insert(ScrubRuleWriterRuleKind::Keys);
        rules.push(ScrubRuleWriterRule {
            reference: place.reference.clone(),
            kind: ScrubRuleWriterRuleKind::Keys,
            pattern: None,
            keys: Some(vec![own_raw.to_string()]),
        });
    }
    rules
}

/// Parses and holds OneUptime AI's answer to the asked places (`readScrubRuleWriterAnswer`).
pub fn read_scrub_rule_writer_answer(
    content: &str,
    places: &[ScrubRuleWriterPlace],
) -> Option<Vec<ScrubRuleWriterRule>> {
    let answer = read_strict_answer(content, &answer_shape())?;
    let raw_rules = answer.get("rules")?.as_array()?;
    let mut out = Vec::new();
    for place in places {
        let matched: Vec<RawWrittenRule> = raw_rules
            .iter()
            .filter_map(|item| {
                let obj = item.as_object()?;
                if obj.get("ref").and_then(Value::as_str) != Some(place.reference.as_str()) {
                    return None;
                }
                let kind = obj.get("kind").and_then(Value::as_str)?.to_string();
                let pattern = obj
                    .get("pattern")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let keys = obj.get("keys").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                });
                Some(RawWrittenRule {
                    kind,
                    pattern,
                    keys,
                })
            })
            .collect();
        out.extend(keep_rules_of_place(place, &matched));
    }
    Some(out)
}

/// Computes the stable input hash for caching OneUptime AI's scrub rule answer on a finding
/// (`getScrubRuleWriterInputHash`, #10752).
pub fn scrub_rule_writer_input_hash(place: &ScrubRuleWriterPlace) -> String {
    let unique_sorted = |items: Vec<String>| -> Vec<String> {
        let mut set: Vec<String> = items
            .into_iter()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        set.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        set
    };
    let signal_str = match place.signal {
        ScrubRuleSignal::Log => "log",
        ScrubRuleSignal::Trace => "trace",
        ScrubRuleSignal::Metric => "metric",
    };
    let payload = json!([
        SCRUB_RULE_WRITER_INSTRUCTIONS,
        place.data_type_id,
        place.data_type_name,
        place.category,
        place.found_by,
        signal_str,
        place.location,
        place.attribute_key.as_deref().unwrap_or(""),
        place.location_kind,
        unique_sorted(place.neighbours.clone()),
        unique_sorted(place.shapes.iter().map(|s| s.shape.clone()).collect()),
    ])
    .to_string();
    sha256_hex(&payload)
}

/// Serializes written rules for persistence on `DataStoreFinding.aiScrubRules`
/// (`toKeptScrubRuleWriterRules`).
pub fn to_kept_scrub_rule_writer_rules(rules: &[ScrubRuleWriterRule]) -> Value {
    let items: Vec<Value> = rules
        .iter()
        .map(|rule| match rule.kind {
            ScrubRuleWriterRuleKind::Keys => json!({
                "kind": "keys",
                "keys": rule.keys.clone().unwrap_or_default(),
            }),
            ScrubRuleWriterRuleKind::Pattern => json!({
                "kind": "pattern",
                "pattern": rule.pattern.clone().unwrap_or_default(),
            }),
        })
        .collect();
    json!({ "rules": items })
}

/// Reads cached rules from `DataStoreFinding.aiScrubRules`, validating them against `place`
/// (`readKeptScrubRuleWriterRules`). Returns `None` when not cached or malformed.
pub fn read_kept_scrub_rule_writer_rules(
    kept: Option<&Value>,
    place: &ScrubRuleWriterPlace,
) -> Option<Vec<ScrubRuleWriterRule>> {
    let arr = kept?.as_object()?.get("rules")?.as_array()?;
    let mut written = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object()?;
        let kind = obj.get("kind").and_then(Value::as_str)?.to_string();
        let pattern = obj
            .get("pattern")
            .and_then(Value::as_str)
            .map(str::to_string);
        let keys = obj.get("keys").and_then(Value::as_array).map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        });
        written.push(RawWrittenRule {
            kind,
            pattern,
            keys,
        });
    }
    Some(keep_rules_of_place(place, &written))
}

/// Converts a validated AI-written rule into a planner candidate (`toScrubRuleCandidate`).
pub fn to_scrub_rule_candidate(
    rule: &ScrubRuleWriterRule,
    place: &ScrubRuleWriterPlace,
    target: &ScrubTarget,
) -> ScrubRuleCandidate {
    let action = scrub_action_of_category(&place.category).to_string();
    let fields_to_scrub = fields_to_scrub_of_target(target).to_string();
    match rule.kind {
        ScrubRuleWriterRuleKind::Keys => ScrubRuleCandidate {
            source: ScrubRuleSource::OneUptimeAi,
            signal: target.signal,
            pattern_type: "namedKeys".to_string(),
            custom_regex: None,
            attribute_keys: rule.keys.clone().unwrap_or_default(),
            scrub_action: action,
            fields_to_scrub,
            hashes_for_security_events: false,
        },
        ScrubRuleWriterRuleKind::Pattern => ScrubRuleCandidate {
            source: ScrubRuleSource::OneUptimeAi,
            signal: target.signal,
            pattern_type: "custom".to_string(),
            custom_regex: Some(rule.pattern.clone().unwrap_or_default()),
            attribute_keys: place
                .attribute_key
                .as_ref()
                .map(|k| vec![k.clone()])
                .unwrap_or_default(),
            scrub_action: action,
            fields_to_scrub,
            hashes_for_security_events: false,
        },
    }
}

/// Asks OneUptime AI to write scrub rule candidates for `places` (`ScrubRuleWriter.write`), for
/// the AI rules that have their issue contained.
pub async fn write_scrub_rules(
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    places: &[ScrubRuleWriterPlace],
    for_rules: Option<ForRules<'_>>,
) -> ScrubRuleWriterOutcome {
    let slice = &places[..places.len().min(MAX_SCRUB_RULE_WRITER_PLACES)];
    if slice.is_empty() {
        return ScrubRuleWriterOutcome::Nothing(nothing::NO_PLACE);
    }
    let picked = for_rules.and_then(|by| picked_provider(&by.rules.llm_provider_id));
    match llm.automatic_work_blocker(project_id, picked).await {
        Ok(Some(PROVIDER_MISSING)) => {
            return ScrubRuleWriterOutcome::Nothing(nothing::NO_PROVIDER);
        }
        Ok(Some(INSUFFICIENT_AI_BALANCE)) => {
            return ScrubRuleWriterOutcome::Nothing(nothing::NO_CREDITS);
        }
        Ok(Some(PROJECT_DAILY_LIMIT_REACHED)) => {
            return ScrubRuleWriterOutcome::Nothing(nothing::DAILY_LIMIT);
        }
        Ok(_) => {}
        Err(error) => {
            tracing::info!(%project_id, %error, "DataSecurity scrub rules: could not check LLM provider");
            return ScrubRuleWriterOutcome::Nothing(nothing::CALL_FAILED);
        }
    }
    let prompt = build_scrub_rule_writer_prompt(slice);
    // Asked once: the next look at the issue asks again.
    let response = match ask_within(
        llm,
        CallRequest {
            project_id,
            user_id: None,
            feature: Feature::WriteScrubRules,
            prompt: &prompt,
            max_tokens: SCRUB_RULE_WRITER_MAX_TOKENS,
            temperature: Some(SCRUB_RULE_WRITER_TEMPERATURE),
            protect_request_parameters: true,
            for_rules,
        },
        RunBounds {
            default_timeout_in_ms: Some(SCRUB_RULE_WRITER_TIMEOUT_IN_MS),
            request_retries: Some(0),
            ..RunBounds::default()
        },
    )
    .await
    {
        Ok(response) => response,
        Err(error) => {
            tracing::info!(
                %project_id,
                %error,
                "DataSecurity scrub rules: could not ask OneUptime AI"
            );
            return ScrubRuleWriterOutcome::Nothing(nothing::CALL_FAILED);
        }
    };
    match read_scrub_rule_writer_answer(&response.content, slice) {
        Some(rules) => ScrubRuleWriterOutcome::Written(rules),
        None => ScrubRuleWriterOutcome::Nothing(nothing::UNREADABLE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_ai::store::{LlmLogRecord, LlmLogStatus};
    use ou_ai::{AiLogRequest, AiLogResponse};
    use ou_db_pg::DbError;
    use parking_lot::Mutex;

    /// A model that writes no rule, and keeps what it was asked.
    #[derive(Debug, Default)]
    struct Model {
        asked: Mutex<Vec<AiLogRequest>>,
    }

    #[async_trait::async_trait]
    impl ProjectLlm for Model {
        async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
            Ok(())
        }

        async fn execute_with_logging(
            &self,
            request: AiLogRequest,
        ) -> Result<AiLogResponse, DbError> {
            let llm_log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
            self.asked.lock().push(request);
            Ok(AiLogResponse {
                content: r#"{"rules":[]}"#.to_string(),
                tool_calls: None,
                stop_reason: None,
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log,
            })
        }
    }

    fn sample_place() -> ScrubRuleWriterPlace {
        ScrubRuleWriterPlace {
            reference: "P1".to_string(),
            data_type_id: "custom:1".to_string(),
            data_type_name: "Customer ID".to_string(),
            category: "Contact and identity".to_string(),
            found_by: "value",
            signal: ScrubRuleSignal::Log,
            location: "attributes.customer_id".to_string(),
            attribute_key: Some("customer_id".to_string()),
            location_kind: "Attribute".to_string(),
            neighbours: vec!["request_id".to_string(), "method".to_string()],
            shapes: vec![ScrubRuleWriterShape {
                shape: "AAAA-999999".to_string(),
                share: 1.0,
            }],
            value_count: 10,
            average_length: 11.0,
        }
    }

    #[test]
    fn answer_rejects_other_keys_and_unsafe_regex_and_keeps_valid_rules() {
        let place = sample_place();
        let raw = r#"{"rules":[
            {"ref":"P1","kind":"pattern","pattern":"\\bCUST-\\d{6}\\b"},
            {"ref":"P1","kind":"keys","keys":["other_key"]},
            {"ref":"P9","kind":"pattern","pattern":"abc"}
        ]}"#;
        let rules =
            read_scrub_rule_writer_answer(raw, std::slice::from_ref(&place)).unwrap_or_default();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].kind, ScrubRuleWriterRuleKind::Pattern);
        assert_eq!(rules[0].pattern.as_deref(), Some(r"\bCUST-\d{6}\b"));

        let keys_raw = r#"{"rules":[{"ref":"P1","kind":"keys","keys":["customer_id","extra"]}]}"#;
        let key_rules = read_scrub_rule_writer_answer(keys_raw, &[place]).unwrap_or_default();
        assert_eq!(key_rules.len(), 1);
        assert_eq!(key_rules[0].keys, Some(vec!["customer_id".to_string()]));
    }

    #[tokio::test]
    async fn a_scrub_rule_is_asked_for_once_with_the_time_of_its_provider() {
        let model = Model::default();
        let written = write_scrub_rules(&model, Uuid::new_v4(), &[sample_place()], None).await;
        assert!(
            matches!(&written, ScrubRuleWriterOutcome::Written(rules) if rules.is_empty()),
            "{written:?}"
        );
        let asked = model.asked.lock();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].seconds_on(None), 90);
        assert_eq!(asked[0].seconds_on(Some(900)), 900);
        assert_eq!(asked[0].request_retries, Some(0));
    }

    #[test]
    fn input_hash_is_independent_of_ref_counts_and_order() {
        let a = sample_place();
        let mut b = sample_place();
        b.reference = "P7".to_string();
        b.value_count = 999;
        b.average_length = 42.5;
        b.neighbours.reverse();
        assert_eq!(
            scrub_rule_writer_input_hash(&a),
            scrub_rule_writer_input_hash(&b)
        );
    }

    #[test]
    fn kept_rules_roundtrip_and_validate() {
        let place = sample_place();
        let rules = vec![ScrubRuleWriterRule {
            reference: "P1".to_string(),
            kind: ScrubRuleWriterRuleKind::Pattern,
            pattern: Some(r"\bCUST-\d{6}\b".to_string()),
            keys: None,
        }];
        let stored = to_kept_scrub_rule_writer_rules(&rules);
        let read = read_kept_scrub_rule_writer_rules(Some(&stored), &place);
        assert_eq!(read, Some(rules));
    }
}
