//! Replay scrubbing, LogScrubRuleService, TraceScrubRuleService, and secret hiding.

use super::room_for_rules::LONGEST_FOR_A_RECORD;
use super::scrub_rules::compile_for_a_batch;
use super::*;
use crate::otlp_codec::{SentAs, SentAttributes};
use crate::scrub_json_keys::{hide_every_text, HiddenNumbers};
use crate::service_resolution::{same_text, SERVICE_ENTITY_TYPE, SERVICE_NAME_STAMP};
use ou_config::js::utf16_len;
use std::collections::BTreeSet;

/// What the rules did to one value of a session replay recording.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplayValueScrub {
    /// What the rules left of the value, when they changed it.
    pub scrubbed: Option<String>,
    /// How many times a rule changed it (`stringsScrubbed`).
    pub changes: u64,
    /// Whether it was too long to be read (`skippedOversizedStrings`).
    pub is_oversized: bool,
}

/// The rules of `rules` that apply to a session replay of the RUM application
/// `rum_application_id` (`getScrubRulesOfRecord`, #10433): those for every service and
/// application, and the application's own - a rule that names another service scrubs that
/// service's logs alone, and a replay is no service's.
pub fn replay_scrub_rules(
    rules: Vec<CompiledScrubRule>,
    rum_application_id: &str,
) -> Vec<CompiledScrubRule> {
    rules
        .into_iter()
        .filter(|compiled| {
            compiled
                .rule
                .service_id
                .as_deref()
                .map(trim_js)
                .is_none_or(|service| service.is_empty() || service == rum_application_id)
        })
        .collect()
}

/// A project's rules as they read the values of a session replay, one after the other. They have a
/// limited time for all of it.
pub struct ReplayReader<'a> {
    rules: &'a [CompiledScrubRule],
    project_id: &'a str,
    secret: &'a str,
    time: TimeToRead,
}

impl std::fmt::Debug for ReplayReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplayReader")
            .field("rules", &self.rules.len())
            .field("project_id", &self.project_id)
            .field("time", &self.time)
            .finish_non_exhaustive()
    }
}

impl<'a> ReplayReader<'a> {
    /// The rules of `project_id`, with the `secret` that a Hash rule's tokens are made with. What
    /// this thread reads with them from now on may take as long as a record of the telemetry.
    pub fn new(rules: &'a [CompiledScrubRule], project_id: &'a str, secret: &'a str) -> Self {
        Self::for_up_to(LONGEST_FOR_A_RECORD, rules, project_id, secret)
    }

    /// As [`Self::new`], with `longest` for it.
    pub fn for_up_to(
        longest: Duration,
        rules: &'a [CompiledScrubRule],
        project_id: &'a str,
        secret: &'a str,
    ) -> Self {
        Self {
            rules,
            project_id,
            secret,
            time: TimeToRead::of(longest),
        }
    }

    /// Whether every rule had time for each of the values so far.
    pub fn had_time(&self) -> bool {
        !self.time.is_over()
    }

    /// [`scrub_replay_tags`], if there is time for it.
    pub fn tags(
        &mut self,
        tags: &BTreeMap<String, String>,
        rum_application_id: &str,
    ) -> BTreeMap<String, String> {
        if !self.time.is_left_for(usize::MAX) {
            return tags.clone();
        }
        scrub_replay_tags(
            tags,
            self.rules,
            self.project_id,
            rum_application_id,
            self.secret,
        )
    }
}

/// The keys a value is read under, one for each set of types they name (`keysReadApart`,
/// #11501): a pattern rule reads a value under a key by the types the key names, and a Custom
/// rule alike under any, so a field's `name="phone"` and `type="tel"` read it alike - once.
pub(super) fn replay_keys_read_apart<'a>(keys: &[&'a str]) -> Vec<&'a str> {
    const READ_UNDER_KEY: [BuiltInFinder; 5] = [
        BuiltInFinder::PhoneNumber,
        BuiltInFinder::Ssn,
        BuiltInFinder::CreditCard,
        BuiltInFinder::PostalCode,
        BuiltInFinder::Coordinates,
    ];
    let mut named: HashSet<Vec<bool>> = HashSet::new();
    let mut apart = Vec::new();
    for key in keys.iter().filter(|key| !key.is_empty()) {
        let types: Vec<bool> = READ_UNDER_KEY
            .iter()
            .map(|finder| does_key_name(key, finder.data_type_id()))
            .collect();
        if named.insert(types) {
            apart.push(*key);
        }
    }
    apart
}

/// The value rules over one text of a session replay recording
/// (`SessionReplayScrubService.scrubString`): `key` is the property or DOM attribute it is the
/// value of, when it is one, and `also_keys` what else names it - a form field's name, id,
/// autocomplete and type (#11501) - and a pattern rule reads it as those keys say
/// (`scrubRegExpUnderKeys`, #11383): a Phone Number rule hides `02012345678` under `data-phone`.
/// A rule of keys finds nothing in free text: a Sensitive Attribute Keys rule is told by the key
/// ([`scrub_replay_value_for_key`]), a Named Attributes rule reads no value of a recording.
pub fn scrub_replay_text(
    value: &str,
    key: Option<&str>,
    also_keys: &[String],
    reader: &mut ReplayReader<'_>,
) -> ReplayValueScrub {
    let (rules, project_id, secret) = (reader.rules, reader.project_id, reader.secret);
    let mut outcome = ReplayValueScrub::default();
    if value.is_empty() {
        return outcome;
    }
    if utf16_len(value) > MAX_REPLAY_SCANNED_TEXT_UNITS {
        outcome.is_oversized = true;
        return outcome;
    }
    let keys: Vec<&str> = key
        .into_iter()
        .chain(also_keys.iter().map(String::as_str))
        .collect();
    let read_under = replay_keys_read_apart(&keys);
    let mut result = value.to_string();
    let mut hidden = HiddenInRecord::of(value.len(), false);
    for compiled in rules.iter().filter(|compiled| {
        !matches!(
            compiled.rule.pattern_type,
            ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
        )
    }) {
        if !reader.time.is_left_for(result.len()) {
            break;
        }
        let scrubbed = scrub_value_under_keys(
            &result,
            &read_under,
            HeldValue::Text,
            compiled,
            project_id,
            secret,
            &mut hidden,
        );
        if let Some((scrubbed, _)) = scrubbed.filter(|(scrubbed, _)| *scrubbed != result) {
            outcome.changes += 1;
            result = scrubbed;
        }
    }
    hidden.room.say(project_id);
    if result != value {
        outcome.scrubbed = Some(result);
    }
    outcome
}

/// What the rules leave of a text held under `key` in a session replay recording
/// (`SessionReplayScrubService.scrubValueForKey`): a Sensitive Attribute Keys rule whose key
/// pattern `key` - or what else names the value, `also_keys` - matches hides the whole value,
/// which is what catches a secret of no shape (a random password, an opaque token) under
/// `attributes.value` or `attributes["data-token"]`; else the value rules read it under them
/// ([`scrub_replay_text`]).
pub fn scrub_replay_value_for_key(
    key: &str,
    value: &str,
    also_keys: &[String],
    reader: &mut ReplayReader<'_>,
) -> ReplayValueScrub {
    let (rules, project_id, secret) = (reader.rules, reader.project_id, reader.secret);
    for compiled in rules
        .iter()
        .filter(|compiled| compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys)
    {
        if !reader.time.is_left_for(key.len()) {
            break;
        }
        let Some(regex) = compiled.regex.as_ref() else {
            continue;
        };
        if regex.is_match(key) || also_keys.iter().any(|naming| regex.is_match(naming)) {
            return ReplayValueScrub {
                scrubbed: Some(apply_scrub_action(
                    value,
                    &compiled.rule,
                    project_id,
                    secret,
                )),
                changes: 1,
                is_oversized: false,
            };
        }
    }
    scrub_replay_text(value, Some(key), also_keys, reader)
}

/// A number under `key` in a session replay recording, as a log rule reads one
/// (`SessionReplayScrubService.scrubNumberForKey`, #11383, #11500): kept, unless a pattern rule
/// reads a number under that key - a Phone Number rule under `phone` - or finds a value of its
/// type in its digits alone (a card number, or a national id by the rule "Scrub it" made for it,
/// #11565), and hides some of its text: then the rule's text, as a string. Under a key that looks secret, a Sensitive Attribute Keys rule hides a
/// number Data Security finds sensitive data in, and keeps every other. `None` when it stays the
/// number it is; with how many times a rule changed it.
pub fn scrub_replay_number(
    key: &str,
    number: &serde_json::Number,
    reader: &mut ReplayReader<'_>,
) -> (Option<String>, u64) {
    let (rules, project_id, secret) = (reader.rules, reader.project_id, reader.secret);
    if number.as_f64().is_none_or(|value| !value.is_finite()) {
        return (None, 0);
    }
    let text = number.to_string();
    let mut result = text.clone();
    let mut changes = 0u64;
    let mut hidden = HiddenInRecord::of(text.len(), false);
    for compiled in rules {
        if !reader.time.is_left_for(result.len()) {
            break;
        }
        match compiled.rule.pattern_type {
            ScrubPatternType::NamedKeys => {}
            ScrubPatternType::SensitiveKeys => {
                let hides = names_key(compiled, key) && {
                    let sent = serde_json::Value::Number(number.clone());
                    is_sensitive_number(key, &FieldValue::from(&sent))
                };
                if hides {
                    return (
                        Some(apply_scrub_action(
                            &text,
                            &compiled.rule,
                            project_id,
                            secret,
                        )),
                        1,
                    );
                }
            }
            _ => {
                let scrubbed = scrub_value_under_keys(
                    &result,
                    &[key],
                    HeldValue::Number,
                    compiled,
                    project_id,
                    secret,
                    &mut hidden,
                );
                if let Some((scrubbed, _)) = scrubbed.filter(|(scrubbed, _)| *scrubbed != result) {
                    changes += 1;
                    result = scrubbed;
                }
            }
        }
    }
    if result == text {
        (None, changes)
    } else {
        (Some(result), changes)
    }
}

/// A session's tags as the project's rules leave them (`SessionReplayScrubService.scrubTags`,
/// #11458): read as a log record's attributes are, by the log engine - a pattern rule finds its
/// matches in their values, a Sensitive Attribute Keys rule hides every tag under a key that
/// looks secret, a Named Attributes rule the whole value of each tag it names. The keys stay as
/// the page wrote them; nothing is counted as a log's.
pub fn scrub_replay_tags(
    tags: &BTreeMap<String, String>,
    rules: &[CompiledScrubRule],
    project_id: &str,
    rum_application_id: &str,
    secret: &str,
) -> BTreeMap<String, String> {
    if rules.is_empty() || tags.is_empty() {
        return tags.clone();
    }
    let mut record = LogItemV3 {
        id: String::new(),
        created_at: String::new(),
        project_id: project_id.to_string(),
        primary_entity_id: rum_application_id.to_string(),
        primary_entity_type: None,
        time: String::new(),
        time_unix_nano: 0,
        severity_text: String::new(),
        severity_number: 0,
        attributes: tags.clone(),
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: crate::otlp_codec::ScalarEntityKeys::default(),
        trace_id: None,
        span_id: None,
        session_id: String::new(),
        body: None,
        observed_time_unix_nano: None,
        dropped_attributes_count: None,
        flags: None,
        retention_date: String::new(),
    };
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut record, rules, secret, Utc::now(), &mut sidecars);
    tags.iter()
        .map(|(key, value)| {
            let left = record.attributes.get(key).unwrap_or(value);
            (key.clone(), left.clone())
        })
        .collect()
}

/// Whether a Sensitive Attribute Keys rule's denylist names an attribute's key, as ingest reads
/// the key (`SCRUB_RULE_SENSITIVE_KEY_REGEX`, case aside).
pub fn is_sensitive_attribute_key(key: &str) -> bool {
    builtin_scrub_regexes()
        .sensitive_keys
        .as_ref()
        .is_some_and(|re| re.is_match(key))
}

pub(super) fn truncate_hour_str(dt: DateTime<Utc>) -> String {
    let floored = dt
        .with_minute(0)
        .and_then(|d| d.with_second(0))
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(dt);
    format_ch_datetime(floored)
}

/// Adds `delta` (callers pass only counts above zero) to `rule_id`'s count.
pub(super) fn record_value_count(counts: &mut HashMap<String, u64>, rule_id: &str, delta: u64) {
    *counts.entry(rule_id.to_string()).or_insert(0) += delta;
}

/// The attributes that say which version of its service a record is from
/// (`SERVICE_VERSION_KEYS`).
const SERVICE_VERSION_KEYS: [&str; 2] = ["resource.service.version", "service.version"];

/// The longest version that values are counted by, in UTF-16 units
/// (`MAX_SERVICE_VERSION_LENGTH`).
const MAX_COUNTED_VERSION_LENGTH: usize = 128;

/// The version that a record's values are counted by: none when it says none, and when it says a
/// longer one (`readServiceVersion`).
fn counted_version(attributes: &BTreeMap<String, String>) -> &str {
    let said = SERVICE_VERSION_KEYS
        .iter()
        .filter_map(|key| attributes.get(*key))
        .map(|version| trim_js(version))
        .find(|version| !version.is_empty());
    said.filter(|version| utf16_len(version) <= MAX_COUNTED_VERSION_LENGTH)
        .unwrap_or_default()
}

/// Hands on what the rules changed in a record, with the version its `attributes` say once they
/// are scrubbed.
pub(super) fn flush_value_counts(
    counts: HashMap<String, u64>,
    project_id: &str,
    signal: &str,
    service_id: &str,
    attributes: &BTreeMap<String, String>,
    now: DateTime<Utc>,
    sidecars: &mut ScrubSidecars,
) {
    if counts.is_empty() {
        return;
    }
    let service_version = counted_version(attributes);
    let hour = truncate_hour_str(now);
    let now_str = format_ch_datetime(now);
    for (rule_id, value_count) in counts {
        sidecars.count_values(ScrubRuleValueCountV1 {
            project_id: project_id.to_string(),
            scrub_rule_id: rule_id,
            signal: signal.to_string(),
            service_id: service_id.to_string(),
            service_version: service_version.to_string(),
            hour: hour.clone(),
            value_count,
            last_changed_at: now_str.clone(),
        });
    }
}

/// The attributes the session replay recorders write a record's session id in
/// (`SESSION_ID_ATTRIBUTE_KEYS`): the id a recording is filed under, which the browser and mobile
/// recorders hand the page's own telemetry, and which its `sessionId` column keeps.
pub const SESSION_ID_ATTRIBUTE_KEYS: [&str; 2] = ["session.id", "resource.session.id"];

/// Where an AI call's conversation id is read from (`LlmConversationIdAttributeKeys`), as
/// [`LlmModelPriceService::enrich_span`] reads it.
pub const LLM_CONVERSATION_ID_ATTRIBUTE_KEYS: [&str; 5] = [
    "gen_ai.conversation.id",
    "session.id",
    "langfuse.session.id",
    "traceloop.association.properties.session_id",
    "ai.telemetry.metadata.sessionId",
];

/// The attribute keys of a record that hold its own session id or AI conversation id - the
/// very value its `sessionId` or `llmConversationId` column stores (`correlationIdAttributeKeys`,
/// #8924). They are correlation ids, as a trace id is, not secrets: a Sensitive Attribute Keys
/// or Named Attributes rule keeps them, since the record keeps the same id in its column and
/// hiding it in one field protects nothing while unlinking the record from its recording, its
/// erasure and what reads the attribute. Every other value under such a key is hidden as before.
/// Read before any rule changes them.
pub fn correlation_id_attribute_keys(
    attributes: &BTreeMap<String, String>,
    session_id: &str,
    llm_conversation_id: &str,
) -> HashSet<&'static str> {
    let mut kept = HashSet::new();
    // Each read as its column reads it: the text, trimmed (`extract_session_id`).
    if !session_id.is_empty() {
        for key in SESSION_ID_ATTRIBUTE_KEYS {
            if attributes
                .get(key)
                .is_some_and(|value| value.trim() == session_id)
            {
                kept.insert(key);
            }
        }
    }
    if !llm_conversation_id.is_empty() {
        for key in LLM_CONVERSATION_ID_ATTRIBUTE_KEYS {
            if attributes
                .get(key)
                .is_some_and(|value| value.trim() == llm_conversation_id)
            {
                kept.insert(key);
            }
        }
    }
    kept
}

/// The service a record is filed under, as the rules for one service are held to it.
struct ServiceOfRecord {
    id: String,
    /// The name its telemetry came under, in lower case. None for a record that is filed under no
    /// service.
    name: Option<String>,
}

impl ServiceOfRecord {
    /// The service of a record filed under `id`, read before any rule changes its attributes.
    fn of(id: &str, entity_type: Option<&str>, attributes: &BTreeMap<String, String>) -> Self {
        let name = attributes
            .get(SERVICE_NAME_STAMP)
            .filter(|_| entity_type == Some(SERVICE_ENTITY_TYPE));
        Self {
            id: id.to_string(),
            name: name.map(|name| same_text(name)),
        }
    }

    /// Whether `rule` reads its records: a rule for every service, for this one, or for one whose
    /// telemetry came under the same name before it was deleted and added back (#20395).
    fn is_read_by(&self, rule: &ScrubRule) -> bool {
        let Some(id) = rule.service_id.as_deref().filter(|id| !id.is_empty()) else {
            return true;
        };
        id == self.id || (self.name.is_some() && self.name == rule.service_name)
    }
}

/// Fail-closed log scrubbing service.
#[derive(Debug, Default)]
pub struct LogScrubRuleService;

impl LogScrubRuleService {
    /// Loads and compiles log scrub rules fail-closed from `store`.
    pub async fn load_compiled(
        store: &dyn ScrubRuleStore,
        project_id: &str,
    ) -> Result<Vec<CompiledScrubRule>, ScrubRulesUnreadableError> {
        let rules = store.load_log_scrub_rules(project_id).await?;
        compile_for_a_batch(rules, project_id, "logs")
    }

    /// Scrubs a `LogItemV3` in place and records value-count sidecars.
    pub fn scrub_log(
        log: &mut LogItemV3,
        rules: &[CompiledScrubRule],
        encryption_secret: &str,
        now: DateTime<Utc>,
        sidecars: &mut ScrubSidecars,
    ) {
        Self::scrub_within(
            LONGEST_FOR_A_RECORD,
            log,
            rules,
            encryption_secret,
            now,
            sidecars,
        );
    }

    pub(super) fn scrub_within(
        longest: Duration,
        log: &mut LogItemV3,
        rules: &[CompiledScrubRule],
        encryption_secret: &str,
        now: DateTime<Utc>,
        sidecars: &mut ScrubSidecars,
    ) {
        if rules.is_empty() {
            return;
        }
        let user_snapshot = sidecars
            .captures_users()
            .then(|| (log.body.clone().unwrap_or_default(), log.attributes.clone()));
        let keeps_addresses = sidecars.captures_addresses();
        let mut hidden = HiddenInRecord::for_up_to(longest, bytes_of_log(log), keeps_addresses);
        let mut counts: HashMap<String, u64> = HashMap::new();
        // The attributes holding the log's own session id, which its column keeps (#8924).
        let correlation_keys = correlation_id_attribute_keys(&log.attributes, &log.session_id, "");
        let service = ServiceOfRecord::of(
            &log.primary_entity_id,
            log.primary_entity_type.as_deref(),
            &log.attributes,
        );

        // The Sensitive Attribute Keys rules read the keys of a body that is the JSON text of a
        // list or a map before any rule changes its text, whatever their scope says (#6513): every
        // text under a key that looks secret is hidden, inside a JSON text a string of it holds
        // too (#8993).
        for compiled in rules.iter().filter(|compiled| {
            compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys
                && service.is_read_by(&compiled.rule)
        }) {
            if !hidden.room.has_time() {
                break;
            }
            if let Some(body) = log.body.as_mut() {
                let (scrubbed, n) = hide_json_secrets(
                    body,
                    false,
                    compiled,
                    &log.project_id,
                    encryption_secret,
                    &mut hidden.room,
                );
                if n > 0 {
                    *body = scrubbed;
                    record_value_count(&mut counts, &compiled.rule.id, n);
                }
            }
        }

        for compiled in rules {
            if !service.is_read_by(&compiled.rule) {
                continue;
            }
            if !hidden.room.has_time() {
                hide_log(log, &compiled.rule.id, &mut counts);
                break;
            }

            let is_key_targeted = matches!(
                compiled.rule.pattern_type,
                ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
            );

            // 1. Body scrubbing (non-key-targeted rules)
            if !is_key_targeted
                && matches!(
                    compiled.rule.fields_to_scrub,
                    ScrubFieldsTarget::Both | ScrubFieldsTarget::Body
                )
            {
                if let Some(body) = log.body.as_mut() {
                    let scrubbed = scrub_value_under_keys(
                        body,
                        &[],
                        HeldValue::Text,
                        compiled,
                        &log.project_id,
                        encryption_secret,
                        &mut hidden,
                    );
                    if let Some((scrubbed, n)) = scrubbed {
                        *body = scrubbed;
                        record_value_count(&mut counts, &compiled.rule.id, n);
                    }
                }
            }

            // 2. Attributes scrubbing
            if is_key_targeted
                || matches!(
                    compiled.rule.fields_to_scrub,
                    ScrubFieldsTarget::Both | ScrubFieldsTarget::Attributes
                )
            {
                for (k, v) in &mut log.attributes {
                    if is_key_targeted && correlation_keys.contains(k.as_str()) {
                        continue;
                    }
                    let sent_as = log.sent.own.get(k).copied();
                    let changed_n = if is_key_targeted {
                        hide_by_key(
                            k,
                            sent_as,
                            v,
                            compiled,
                            &log.project_id,
                            encryption_secret,
                            &mut hidden.room,
                        )
                    } else {
                        held_value(sent_as, v, compiled).map_or(0, |held| {
                            scrub_kv_value(
                                k,
                                k,
                                held,
                                v,
                                compiled,
                                &log.project_id,
                                encryption_secret,
                                &mut hidden,
                            )
                        })
                    };
                    if changed_n > 0 {
                        record_value_count(&mut counts, &compiled.rule.id, changed_n);
                    }
                }
            }
        }

        hidden.room.say(&log.project_id);
        for (tok, addr) in hidden.addresses.into_iter().flatten() {
            sidecars.record_hashed_address(&log.project_id, &tok, &addr, now);
        }
        if let Some((body_before, attrs_before)) = user_snapshot {
            if !counts.is_empty() {
                sidecars.record_scrubbed_log_users(
                    encryption_secret,
                    &body_before,
                    &attrs_before,
                    log,
                    now,
                );
            }
        }

        flush_value_counts(
            counts,
            &log.project_id,
            "logs",
            &log.primary_entity_id,
            &log.attributes,
            now,
            sidecars,
        );
    }
}

/// Fail-closed trace scrubbing service.
#[derive(Debug, Default)]
pub struct TraceScrubRuleService;

impl TraceScrubRuleService {
    /// Loads and compiles trace scrub rules fail-closed from `store`.
    pub async fn load_compiled(
        store: &dyn ScrubRuleStore,
        project_id: &str,
    ) -> Result<Vec<CompiledScrubRule>, ScrubRulesUnreadableError> {
        let rules = store.load_trace_scrub_rules(project_id).await?;
        compile_for_a_batch(rules, project_id, "traces")
    }

    /// Scrubs a `SpanItemV3` (name, attributes, event attributes, link attributes) in place.
    pub fn scrub_span(
        span: &mut SpanItemV3,
        rules: &[CompiledScrubRule],
        encryption_secret: &str,
        now: DateTime<Utc>,
        sidecars: &mut ScrubSidecars,
    ) {
        Self::scrub_within(
            LONGEST_FOR_A_RECORD,
            span,
            rules,
            encryption_secret,
            now,
            sidecars,
        );
    }

    pub(super) fn scrub_within(
        longest: Duration,
        span: &mut SpanItemV3,
        rules: &[CompiledScrubRule],
        encryption_secret: &str,
        now: DateTime<Utc>,
        sidecars: &mut ScrubSidecars,
    ) {
        if rules.is_empty() {
            return;
        }
        let user_before = sidecars
            .captures_users()
            .then(|| snapshot_span_user_values(span));
        let keeps_addresses = sidecars.captures_addresses();
        let mut hidden = HiddenInRecord::for_up_to(longest, bytes_of_span(span), keeps_addresses);
        let mut counts: HashMap<String, u64> = HashMap::new();
        // The span's own attributes holding its session id or, on an AI call, its conversation
        // id: what its columns keep (#8924).
        let conversation_id = if span.llm_conversation_id.is_empty() {
            llm_conversation_id_of(&span.attributes)
        } else {
            span.llm_conversation_id.clone()
        };
        let correlation_keys =
            correlation_id_attribute_keys(&span.attributes, &span.session_id, &conversation_id);
        let service = ServiceOfRecord::of(
            &span.primary_entity_id,
            span.primary_entity_type.as_deref(),
            &span.attributes,
        );

        for compiled in rules {
            if !service.is_read_by(&compiled.rule) {
                continue;
            }
            if !hidden.room.has_time() {
                hide_span(span, &compiled.rule.id, &mut counts);
                break;
            }
            let reads = SpanFieldsRead::of(&compiled.rule);
            // A key-targeted rule reads keys, never free text.
            let reads_text = !matches!(
                compiled.rule.pattern_type,
                ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
            );
            let mut scrub_text = |text: &mut String| {
                let scrubbed = scrub_value_under_keys(
                    text,
                    &[],
                    HeldValue::Text,
                    compiled,
                    &span.project_id,
                    encryption_secret,
                    &mut hidden,
                );
                if let Some((scrubbed, n)) = scrubbed {
                    *text = scrubbed;
                    record_value_count(&mut counts, &compiled.rule.id, n);
                }
            };

            // Span name
            if reads.name && reads_text {
                if let Some(name) = span.name.as_mut() {
                    scrub_text(name);
                }
            }

            // The status message: free text a span sets on itself, which only All reaches.
            if reads.all && reads_text {
                if let Some(message) = span.status_message.as_mut().filter(|m| !m.is_empty()) {
                    scrub_text(message);
                }
            }

            // Event names: only All reaches them.
            if reads.all && reads_text {
                for ev in &mut span.events {
                    if let Some(serde_json::Value::String(name)) = ev.get_mut("name") {
                        scrub_text(name);
                    }
                }
            }

            // Span attributes
            if reads.attributes {
                for (k, v) in &mut span.attributes {
                    if !reads_text && correlation_keys.contains(k.as_str()) {
                        continue;
                    }
                    let sent_as = span.sent.own.get(k).copied();
                    let n = if reads_text {
                        held_value(sent_as, v, compiled).map_or(0, |held| {
                            scrub_kv_value(
                                k,
                                k,
                                held,
                                v,
                                compiled,
                                &span.project_id,
                                encryption_secret,
                                &mut hidden,
                            )
                        })
                    } else {
                        hide_by_key(
                            k,
                            sent_as,
                            v,
                            compiled,
                            &span.project_id,
                            encryption_secret,
                            &mut hidden.room,
                        )
                    };
                    if n > 0 {
                        record_value_count(&mut counts, &compiled.rule.id, n);
                    }
                }
            }

            // A link's attributes are the span's, about the span it points at, each read under its
            // key; an event's are read under the name Data Security gives them, its event's name
            // before its key (#11383): the `number` of an event named `phone` is a phone's.
            let reads_under_key = !compiled.own_pattern_only
                && built_in_finder(compiled.rule.pattern_type)
                    .is_some_and(BuiltInFinder::reads_under_key);
            let mut maps: Vec<PartAttributes<'_>> = Vec::new();
            if reads.attributes {
                let numbers = &span.sent.numbers_of_links;
                maps.extend(span.links.iter_mut().enumerate().filter_map(|(at, link)| {
                    Some(PartAttributes {
                        prefix: String::new(),
                        attributes: link.get_mut("attributes")?.as_object_mut()?,
                        numbers: numbers.get(at),
                    })
                }));
            }
            // Event attributes (e.g. exception.message / exception.stacktrace)
            if reads.events {
                let numbers = &span.sent.numbers_of_events;
                maps.extend(
                    span.events
                        .iter_mut()
                        .enumerate()
                        .filter_map(|(at, event)| {
                            let name = event.get("name").and_then(serde_json::Value::as_str);
                            Some(PartAttributes {
                                prefix: format!("{}.", name.unwrap_or_default()),
                                attributes: event.get_mut("attributes")?.as_object_mut()?,
                                numbers: numbers.get(at),
                            })
                        }),
                );
            }
            for part in maps {
                for (k, val) in part.attributes.iter_mut() {
                    let digits_are_numbers = part.numbers.is_some_and(|keys| keys.contains(k));
                    if !reads_text {
                        let n = hide_json_by_key(
                            k,
                            val,
                            digits_are_numbers,
                            compiled,
                            &span.project_id,
                            encryption_secret,
                            &mut hidden.room,
                        );
                        if n > 0 {
                            record_value_count(&mut counts, &compiled.rule.id, n);
                        }
                        continue;
                    }
                    let prefixed;
                    let read_under: &str = if reads_under_key && !part.prefix.is_empty() {
                        prefixed = format!("{}{k}", part.prefix);
                        &prefixed
                    } else {
                        k
                    };
                    let nested = val.is_array() || val.is_object();
                    let (mut owned, held) = match val {
                        serde_json::Value::String(text) => {
                            let sent_as = digits_are_numbers.then_some(SentAs::WholeNumber);
                            let Some(held) = held_value(sent_as, text, compiled) else {
                                continue;
                            };
                            (text.clone(), held)
                        }
                        serde_json::Value::Number(number)
                            if reads_under_key
                                || compiled.rule.pattern_type == ScrubPatternType::Custom =>
                        {
                            (number.to_string(), HeldValue::Number)
                        }
                        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
                            (val.to_string(), HeldValue::Nested)
                        }
                        _ => continue,
                    };
                    let n = scrub_kv_value(
                        k,
                        read_under,
                        held,
                        &mut owned,
                        compiled,
                        &span.project_id,
                        encryption_secret,
                        &mut hidden,
                    );
                    if n > 0 {
                        *val = if nested {
                            serde_json::from_str(&owned).unwrap_or(serde_json::Value::String(owned))
                        } else {
                            serde_json::Value::String(owned)
                        };
                        record_value_count(&mut counts, &compiled.rule.id, n);
                    }
                }
            }
        }

        hidden.room.say(&span.project_id);
        for (tok, addr) in hidden.addresses.into_iter().flatten() {
            sidecars.record_hashed_address(&span.project_id, &tok, &addr, now);
        }
        if span.is_llm_span && !counts.is_empty() {
            copy_llm_identity(span);
        }
        if let Some(before_users) = user_before {
            if !counts.is_empty() {
                let after_users = snapshot_span_user_values(span);
                for (before, after) in before_users.iter().zip(after_users.iter()) {
                    sidecars.record_scrubbed_span_user(
                        encryption_secret,
                        &span.project_id,
                        before,
                        after,
                        now,
                    );
                }
            }
        }

        flush_value_counts(
            counts,
            &span.project_id,
            "traces",
            &span.primary_entity_id,
            &span.attributes,
            now,
            sidecars,
        );
    }
}

/// The attributes of one of a span's events or links, as a rule reads them.
struct PartAttributes<'s> {
    /// What stands before each key for a pattern rule: an event's name.
    prefix: String,
    attributes: &'s mut serde_json::Map<String, serde_json::Value>,
    /// Those in which digits are whole numbers.
    numbers: Option<&'s BTreeSet<String>>,
}

/// What of a span a rule reads, as Node's `TraceScrubEngine` reads it: a
/// Sensitive Attribute Keys rule everything, a Named Attributes rule saved
/// for the name everything (it reads no name), any other rule what it was
/// saved for; a log rule's scope reads as the trace scope it stands for.
#[derive(Debug, Clone, Copy)]
pub(super) struct SpanFieldsRead {
    pub(super) all: bool,
    pub(super) name: bool,
    pub(super) attributes: bool,
    pub(super) events: bool,
}

impl SpanFieldsRead {
    pub(super) fn of(rule: &ScrubRule) -> Self {
        let fields = match (rule.pattern_type, rule.fields_to_scrub) {
            (ScrubPatternType::SensitiveKeys, _)
            | (ScrubPatternType::NamedKeys, ScrubFieldsTarget::Name | ScrubFieldsTarget::Body) => {
                ScrubFieldsTarget::All
            }
            (_, fields) => fields,
        };
        let all = matches!(fields, ScrubFieldsTarget::All | ScrubFieldsTarget::Both);
        Self {
            all,
            name: all || matches!(fields, ScrubFieldsTarget::Name | ScrubFieldsTarget::Body),
            attributes: all || fields == ScrubFieldsTarget::Attributes,
            events: all || fields == ScrubFieldsTarget::Events,
        }
    }
}

/// Hides every text of a log, which there is no time to read for the rule `rule_id`.
fn hide_log(log: &mut LogItemV3, rule_id: &str, counts: &mut HashMap<String, u64>) {
    let texts = log.body.iter_mut().chain(log.attributes.values_mut());
    hide_texts(texts, rule_id, counts);
}

/// Hides every text of a span, which there is no time to read for the rule `rule_id`: its events and
/// its links are left out.
fn hide_span(span: &mut SpanItemV3, rule_id: &str, counts: &mut HashMap<String, u64>) {
    span.events.clear();
    span.links.clear();
    let own = span.name.iter_mut().chain(&mut span.status_message);
    hide_texts(own.chain(span.attributes.values_mut()), rule_id, counts);
}

fn hide_texts<'a>(
    texts: impl Iterator<Item = &'a mut String>,
    rule_id: &str,
    counts: &mut HashMap<String, u64>,
) {
    for text in texts.filter(|text| !text.is_empty()) {
        *text = SCRUB_REDACTED_TEXT.to_string();
        record_value_count(counts, rule_id, 1);
    }
}

/// What a Sensitive Attribute Keys rule hides of a text no secret key names - an attribute's
/// value, an event's text, a log body - and how many pieces it hid: when the text is the JSON text
/// of a list or a map, the texts and the sensitive numbers ([`sensitive_numbers`]) under each key
/// inside it that names a secret, a key inside an OTLP `{key, value}` pair naming its value, and
/// the JSON texts its strings hold read the same way (`hideUnderSensitiveKeys`, #8993, #6513). Any
/// other text is kept as it is.
fn hide_json_secrets(
    text: &str,
    digits_are_numbers: bool,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    room: &mut RoomForRules,
) -> (String, u64) {
    let is_sensitive_key = |key: &str| names_key(compiled, key);
    let mut hide_text = |text: &str| apply_scrub_action(text, &compiled.rule, project_id, secret);
    let mut numbers_under =
        |key: &str, json: &str| sensitive_numbers(key, json, digits_are_numbers, room);
    let mut rule = JsonKeysRule::new(&is_sensitive_key, &mut hide_text)
        .with_digits_as_numbers(digits_are_numbers)
        .with_numbers(&mut numbers_under);
    let scrubbed = hide_under_sensitive_keys(text, &mut rule);
    let hidden = rule.hidden();
    (scrubbed, hidden)
}

/// The longest JSON text of a list or a map read for the numbers in it: what a scan reads of a
/// value (`MAX_STORED_TEXT_LENGTH`), in UTF-16 code units.
const MAX_STORED_TEXT_LENGTH: usize = 64 * 1024;

/// `text`'s first `units` UTF-16 code units, a character never cut.
pub(super) fn first_utf16_units(text: &str, units: usize) -> &str {
    let mut counted = 0usize;
    for (byte, character) in text.char_indices() {
        counted += character.len_utf16();
        if counted > units {
            return &text[..byte];
        }
    }
    text
}

/// Whether Data Security finds sensitive data in a number under a key that looks secret, read as
/// the field it classifies (`isSensitiveDataInNumber`, #11565): a card's or an SSN's digits. An AI
/// call's token counts, a count, a time stay the numbers they are.
fn is_sensitive_number(key: &str, number: &FieldValue) -> bool {
    let read_key = first_utf16_units(key, MAX_FIELD_PATH_LENGTH);
    let values = std::slice::from_ref(number);
    !classify_field(read_key, values, Scanner::built_in()).is_empty()
}

/// The numbers of the value of a key that looks secret that a Sensitive Attribute Keys rule hides,
/// by the value's JSON text (`findSensitiveKeyNumbers`, #11565): a number when it is sensitive
/// itself; in a list or a map those a finding of Data Security in its text is on, or every one of
/// them under a key that names a type found by its name alone. Every number once the rules have no
/// time left for the record.
fn sensitive_numbers(
    key: &str,
    json: &str,
    digits_are_numbers: bool,
    room: &mut RoomForRules,
) -> HiddenNumbers {
    if json.starts_with('"') && !digits_are_numbers {
        return HiddenNumbers::none();
    }
    let numbers = numbers_of_json_text(json, digits_are_numbers);
    let Some(&(start, end)) = numbers.first() else {
        return HiddenNumbers::none();
    };
    if !room.has_time_for(json.len()) {
        return HiddenNumbers::All;
    }
    if !json.starts_with(['[', '{']) {
        return if is_sensitive_number(key, &FieldValue::from(&json[start..end])) {
            HiddenNumbers::All
        } else {
            HiddenNumbers::none()
        };
    }
    let read_key = JsString::from(first_utf16_units(key, MAX_FIELD_PATH_LENGTH));
    let hinted = hinted_data_type_ids(read_key.as_js(), &[]);
    if hinted
        .iter()
        .any(|id| built_in_data_type(id).is_some_and(|info| info.is_found_by_name))
    {
        return HiddenNumbers::All;
    }
    let text = first_utf16_units(json, MAX_STORED_TEXT_LENGTH);
    let options = TextScanOptions {
        hinted_data_type_ids: &hinted,
        recognized: &[],
    };
    let found: Vec<(usize, usize)> =
        find_sensitive_values_with(text, Scanner::built_in(), &options)
            .into_iter()
            .map(|found| (found.start, found.end))
            .collect();
    let mut written = HashSet::new();
    for (start, end) in utf16_ranges_to_bytes(text, &found) {
        for &(number_start, number_end) in &numbers {
            if start < number_end && number_start < end {
                written.insert(json[number_start..number_end].to_string());
            }
        }
    }
    HiddenNumbers::Written(written)
}

fn snapshot_span_user_values(span: &SpanItemV3) -> Vec<String> {
    let mut values: Vec<String> = SPAN_USER_VAULT_ATTRIBUTE_KEYS
        .iter()
        .map(|key| span.attributes.get(*key).cloned().unwrap_or_default())
        .collect();
    values.push(span.llm_user_id.clone().unwrap_or_default());
    values
}

/// Whether a rule that reads keys names this one: Sensitive Attribute Keys by its denylist, Named
/// Attributes by the keys it was given.
fn names_key(compiled: &CompiledScrubRule, key: &str) -> bool {
    match compiled.rule.pattern_type {
        ScrubPatternType::NamedKeys => compiled.keys.matches(key),
        _ => compiled.regex.as_ref().is_some_and(|re| re.is_match(key)),
    }
}

/// Whether a Sensitive Attribute Keys rule keeps the value of a key that looks secret: a number in
/// which Data Security finds nothing, true and false. A text that was written over a number since
/// it was sent is a text.
fn stays_under_a_secret_key(
    key: &str,
    sent_as: Option<SentAs>,
    value: &str,
    room: &mut RoomForRules,
) -> bool {
    match sent_as {
        Some(SentAs::Flag) => matches!(value, "true" | "false"),
        Some(SentAs::WholeNumber | SentAs::Decimal) => value.parse::<f64>().is_ok_and(|number| {
            !number.is_finite()
                || (room.has_time_for(value.len())
                    && !is_sensitive_number(key, &FieldValue::from(value)))
        }),
        Some(SentAs::Nested { .. }) | None => false,
    }
}

/// One rule that reads keys over the attribute `key`, in place, and how many pieces of it it hid.
///
/// Under a key that the rule names, a text is hidden whole, and a list or a map text by text: it
/// keeps its shape, and each text has the token it has alone. A Named Attributes rule hides
/// numbers too, whatever it names; a Sensitive Attribute Keys rule keeps them, and true and false,
/// but for a number in which Data Security finds sensitive data. Under any other key the latter
/// hides the secrets under the keys of a JSON text (#8993).
fn hide_by_key(
    key: &str,
    sent_as: Option<SentAs>,
    value: &mut String,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    room: &mut RoomForRules,
) -> u64 {
    let hides_all = compiled.rule.pattern_type == ScrubPatternType::NamedKeys;
    let digits_are_numbers = sent_as
        == Some(SentAs::Nested {
            digits_are_numbers: true,
        });
    if value.is_empty() {
        return 0;
    }
    if !names_key(compiled, key) {
        if hides_all {
            return 0;
        }
        let (scrubbed, hidden) = hide_json_secrets(
            value,
            digits_are_numbers,
            compiled,
            project_id,
            secret,
            room,
        );
        if hidden > 0 {
            *value = scrubbed;
        }
        return hidden;
    }
    if !hides_all && stays_under_a_secret_key(key, sent_as, value, room) {
        return 0;
    }
    let mut hide_text = |text: &str| apply_scrub_action(text, &compiled.rule, project_id, secret);
    if let Some(SentAs::Nested { .. }) = sent_as {
        let mut numbers_under = |key: &str, json: &str| {
            if hides_all {
                HiddenNumbers::All
            } else {
                sensitive_numbers(key, json, digits_are_numbers, room)
            }
        };
        let is_sensitive_key = |_: &str| true;
        let mut rule = JsonKeysRule::new(&is_sensitive_key, &mut hide_text)
            .with_digits_as_numbers(digits_are_numbers)
            .with_numbers(&mut numbers_under);
        if let Some(scrubbed) = hide_every_text(key, value, &mut rule) {
            *value = scrubbed;
            return rule.hidden();
        }
    }
    *value = hide_text(value);
    1
}

/// [`hide_by_key`] over an attribute of an event or a link, which JSON holds as what it is, but for
/// whole numbers: those are texts there (`digits_are_numbers`).
fn hide_json_by_key(
    key: &str,
    value: &mut serde_json::Value,
    digits_are_numbers: bool,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    room: &mut RoomForRules,
) -> u64 {
    if compiled.rule.pattern_type == ScrubPatternType::NamedKeys && !names_key(compiled, key) {
        return 0;
    }
    let sent_as = match value {
        serde_json::Value::Null => return 0,
        serde_json::Value::String(text) => {
            let sent_as = digits_are_numbers.then_some(SentAs::WholeNumber);
            return hide_by_key(key, sent_as, text, compiled, project_id, secret, room);
        }
        serde_json::Value::Bool(_) => SentAs::Flag,
        serde_json::Value::Number(_) => SentAs::Decimal,
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            SentAs::Nested { digits_are_numbers }
        }
    };
    let mut text = value.to_string();
    let hidden = hide_by_key(
        key,
        Some(sent_as),
        &mut text,
        compiled,
        project_id,
        secret,
        room,
    );
    if hidden > 0 {
        *value = match sent_as {
            SentAs::Nested { .. } => {
                serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text))
            }
            SentAs::WholeNumber | SentAs::Decimal | SentAs::Flag => serde_json::Value::String(text),
        };
    }
    hidden
}

/// What an attribute's `value` is to a pattern rule; none for true and false, which it leaves.
///
/// It reads the texts of a list or a map one by one, and a whole number as its digits: they may be
/// a customer's number (#17438). A number with decimals is no such text, and neither is a whole one
/// to a Credit Card rule: a time in microseconds has a card's sixteen digits. What was written over
/// any of them since it was sent is a text.
fn held_value(
    sent_as: Option<SentAs>,
    value: &str,
    compiled: &CompiledScrubRule,
) -> Option<HeldValue> {
    let is_number = || value.parse::<f64>().is_ok();
    match sent_as {
        Some(SentAs::Nested { .. }) => Some(HeldValue::Nested),
        Some(SentAs::Flag) if matches!(value, "true" | "false") => None,
        Some(SentAs::Decimal) if is_number() => Some(HeldValue::Number),
        Some(SentAs::WholeNumber)
            if compiled.rule.pattern_type == ScrubPatternType::CreditCard && is_number() =>
        {
            Some(HeldValue::Number)
        }
        _ => Some(HeldValue::Text),
    }
}

/// One pattern rule over the value `v` of the attribute `k`, in place, and how many pieces it hid:
/// a text, a number's text or a list's or a map's JSON text (`held`), read as the key it is held
/// under says (`read_under`: `k`, or an event's name before it, #11383).
#[allow(clippy::too_many_arguments)]
fn scrub_kv_value(
    k: &str,
    read_under: &str,
    held: HeldValue,
    v: &mut String,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    hidden: &mut HiddenInRecord,
) -> u64 {
    if v.is_empty() || (!compiled.keys.is_empty() && !compiled.keys.matches(k)) {
        return 0;
    }
    let scrubbed =
        scrub_value_under_keys(v, &[read_under], held, compiled, project_id, secret, hidden);
    scrubbed.map_or(0, |(scrubbed, n)| {
        *v = scrubbed;
        n
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_rule(
        id: &str,
        pattern_type: ScrubPatternType,
        action: ScrubActionType,
        service_id: Option<&str>,
        custom_regex: Option<&str>,
        attribute_keys: Vec<&str>,
    ) -> CompiledScrubRule {
        let rule = ScrubRule {
            id: id.to_string(),
            name: id.to_string(),
            pattern_type,
            custom_regex: custom_regex.map(str::to_string),
            scrub_action: action,
            fields_to_scrub: ScrubFieldsTarget::Both,
            attribute_keys: attribute_keys.into_iter().map(str::to_string).collect(),
            service_id: service_id.map(str::to_string),
            service_name: None,
            sort_order: 0,
        };
        compile_scrub_rules(vec![rule]).remove(0)
    }

    #[test]
    fn replay_scrub_rules_text_value_for_key_number_and_tags_cover_all_paths() {
        let global_email = mk_rule(
            "r-email",
            ScrubPatternType::Email,
            ScrubActionType::Redact,
            None,
            None,
            vec![],
        );
        let app_phone = mk_rule(
            "r-phone",
            ScrubPatternType::PhoneNumber,
            ScrubActionType::Mask,
            Some("rum-app-1"),
            None,
            vec![],
        );
        let other_svc = mk_rule(
            "r-other",
            ScrubPatternType::Ssn,
            ScrubActionType::Redact,
            Some("svc-other"),
            None,
            vec![],
        );
        let sensitive = mk_rule(
            "r-sens",
            ScrubPatternType::SensitiveKeys,
            ScrubActionType::Redact,
            None,
            None,
            vec![],
        );
        let named = mk_rule(
            "r-named",
            ScrubPatternType::NamedKeys,
            ScrubActionType::Redact,
            None,
            None,
            vec!["secret_tag"],
        );
        let custom_num = mk_rule(
            "r-cust",
            ScrubPatternType::Custom,
            ScrubActionType::Redact,
            None,
            Some(r"\d{6}"),
            vec!["pin_code"],
        );

        let filtered = replay_scrub_rules(
            vec![
                global_email,
                app_phone,
                other_svc,
                sensitive,
                named,
                custom_num,
            ],
            "rum-app-1",
        );
        assert_eq!(filtered.len(), 5);
        let mut reader = ReplayReader::new(&filtered, "proj-1", "sec");

        // replay_keys_read_apart deduplicates keys naming identical data types.
        let apart = replay_keys_read_apart(&["phone", "tel", "", "email", "ssn"]);
        assert!(apart.len() >= 2);

        // Empty and oversized values.
        let empty = scrub_replay_text("", None, &[], &mut reader);
        assert_eq!(empty, ReplayValueScrub::default());
        let big = "a".repeat(MAX_REPLAY_SCANNED_TEXT_UNITS + 10);
        let oversized = scrub_replay_text(&big, None, &[], &mut reader);
        assert!(oversized.is_oversized);

        // Email in free text & phone under key/also_keys.
        let email_res = scrub_replay_text(
            "contact alice@example.com now",
            Some("comment"),
            &[],
            &mut reader,
        );
        assert_eq!(email_res.changes, 1);
        assert!(email_res
            .scrubbed
            .as_deref()
            .is_some_and(|s| !s.contains("alice@example.com")));

        let phone_res = scrub_replay_text(
            "415-555-0199",
            Some("value"),
            &["data-phone".to_string()],
            &mut reader,
        );
        assert!(phone_res.changes >= 1);

        // scrub_replay_value_for_key hits SensitiveKeys by key or also_keys, else delegates.
        let by_key = scrub_replay_value_for_key("user_password", "hunter2", &[], &mut reader);
        assert_eq!(by_key.changes, 1);
        assert_ne!(by_key.scrubbed.as_deref(), Some("hunter2"));

        let by_also = scrub_replay_value_for_key(
            "value",
            "tok-xyz",
            &["auth_token".to_string()],
            &mut reader,
        );
        assert_eq!(by_also.changes, 1);

        let delegated = scrub_replay_value_for_key("note", "bob@example.com", &[], &mut reader);
        assert_eq!(delegated.changes, 1);

        // scrub_replay_number: phone under phone key, custom under matching vs non-matching key,
        // sensitive key with sensitive digits, and unchanged normal number.
        let phone_num = serde_json::Number::from(4_155_550_199_u64);
        let (scrubbed_phone, ch_phone) = scrub_replay_number("phone", &phone_num, &mut reader);
        assert!(scrubbed_phone.is_some() && ch_phone >= 1);

        let pin_num = serde_json::Number::from(123_456_u64);
        let (scrubbed_pin, ch_pin) = scrub_replay_number("pin_code", &pin_num, &mut reader);
        assert!(scrubbed_pin.is_some() && ch_pin >= 1);
        let (unmatched_pin, _) = scrub_replay_number("count", &pin_num, &mut reader);
        assert!(unmatched_pin.is_none());

        let ssn_num = serde_json::Number::from(123_456_789_u64);
        let _ = scrub_replay_number("user_ssn_secret", &ssn_num, &mut reader);

        // scrub_replay_tags: empty tags/rules shortcut + scrubbing named/email/sensitive keys.
        let empty_tags = BTreeMap::new();
        assert!(scrub_replay_tags(&empty_tags, &filtered, "proj-1", "rum-app-1", "sec").is_empty());
        let mut tags = BTreeMap::new();
        tags.insert("secret_tag".to_string(), "hide-me".to_string());
        tags.insert("contact".to_string(), "alice@example.com".to_string());
        tags.insert("plain".to_string(), "keep".to_string());
        let scrubbed_tags = scrub_replay_tags(&tags, &filtered, "proj-1", "rum-app-1", "sec");
        assert_ne!(scrubbed_tags["secret_tag"], "hide-me");
        assert!(!scrubbed_tags["contact"].contains("alice@example.com"));
        assert_eq!(scrubbed_tags["plain"], "keep");

        assert!(is_sensitive_attribute_key("api_secret_key"));
        assert!(!is_sensitive_attribute_key("http.method"));
    }

    #[test]
    fn a_number_under_a_secret_key_is_hidden_when_nobody_has_the_time_to_look_at_it() {
        let hides = |json: &str, longest| {
            let mut room = RoomForRules::for_up_to(longest, 0);
            let numbers = sensitive_numbers("card_number", json, false, &mut room);
            matches!(numbers, HiddenNumbers::All)
        };
        for (json, is_sensitive) in [
            ("4539148803436467", true),
            ("7", false),
            ("true", false),
            (r#""x""#, false),
        ] {
            assert_eq!(hides(json, LONGEST_FOR_A_RECORD), is_sensitive, "{json}");
        }
        assert!(hides("7", Duration::ZERO));
        assert!(hides("[7]", Duration::ZERO));
        assert!(!hides("true", Duration::ZERO));
    }

    #[test]
    fn rules_that_have_no_time_leave_a_recording_unread_and_say_so() {
        let email = mk_rule(
            "r-email",
            ScrubPatternType::Email,
            ScrubActionType::Redact,
            None,
            None,
            vec![],
        );
        let rules = replay_scrub_rules(vec![email], "rum-app-1");
        let tags = BTreeMap::from([("contact".to_string(), "alice@example.com".to_string())]);
        for (longest, has_time) in [(LONGEST_FOR_A_RECORD, true), (Duration::ZERO, false)] {
            let mut reader = ReplayReader::for_up_to(longest, &rules, "proj-1", "sec");
            let text = scrub_replay_value_for_key("note", "alice@example.com", &[], &mut reader);
            assert_eq!(text.scrubbed.is_some(), has_time);
            assert_eq!(reader.had_time(), has_time);

            let mut reader = ReplayReader::for_up_to(longest, &rules, "proj-1", "sec");
            assert_eq!(reader.tags(&tags, "rum-app-1") != tags, has_time);
            assert_eq!(reader.had_time(), has_time);
        }

        // scrub_replay_number hides a sensitive credit-card number under SensitiveKeys and leaves benign numbers alone
        let sensitive = mk_rule(
            "sensitive-keys",
            ScrubPatternType::SensitiveKeys,
            ScrubActionType::Redact,
            None,
            None,
            vec![],
        );
        let sens_rules = replay_scrub_rules(vec![sensitive], "rum-app-1");
        let mut reader =
            ReplayReader::for_up_to(LONGEST_FOR_A_RECORD, &sens_rules, "proj-1", "sec");
        let card = serde_json::Number::from(4111_1111_1111_1111_u64);
        let (scrubbed, changes) = scrub_replay_number("card_number", &card, &mut reader);
        assert!(scrubbed.is_some());
        assert_eq!(changes, 1);
        let small = serde_json::Number::from(42u64);
        let (kept, no_changes) = scrub_replay_number("card_number", &small, &mut reader);
        assert!(kept.is_none());
        assert_eq!(no_changes, 0);
    }
}
