//! Replay scrubbing, LogScrubRuleService, TraceScrubRuleService, and secret hiding.

use super::*;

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
    rules: &[CompiledScrubRule],
    project_id: &str,
    secret: &str,
) -> ReplayValueScrub {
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
    for compiled in rules.iter().filter(|compiled| {
        !matches!(
            compiled.rule.pattern_type,
            ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
        )
    }) {
        let (scrubbed, changed) = scrub_value_under_keys(
            &result,
            &read_under,
            HeldValue::Text,
            compiled,
            project_id,
            secret,
        );
        if changed > 0 && scrubbed != result {
            outcome.changes += 1;
            result = scrubbed;
        }
    }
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
    rules: &[CompiledScrubRule],
    project_id: &str,
    secret: &str,
) -> ReplayValueScrub {
    for compiled in rules
        .iter()
        .filter(|compiled| compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys)
    {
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
    scrub_replay_text(value, Some(key), also_keys, rules, project_id, secret)
}

/// A number under `key` in a session replay recording, as a log rule reads one
/// (`SessionReplayScrubService.scrubNumberForKey`, #11383, #11500): kept, unless a pattern rule
/// reads a number under that key - a Phone Number rule under `phone` - or finds a value of its
/// type in its digits alone (a card number, #11565), and hides some of its text: then the rule's
/// text, as a string. Under a key that looks secret, a Sensitive Attribute Keys rule hides a
/// number Data Security finds sensitive data in, and keeps every other. `None` when it stays the
/// number it is; with how many times a rule changed it.
pub fn scrub_replay_number(
    key: &str,
    number: &serde_json::Number,
    rules: &[CompiledScrubRule],
    project_id: &str,
    secret: &str,
) -> (Option<String>, u64) {
    if number.as_f64().is_none_or(|value| !value.is_finite()) {
        return (None, 0);
    }
    let text = number.to_string();
    let mut result = text.clone();
    let mut changes = 0u64;
    for compiled in rules {
        match compiled.rule.pattern_type {
            ScrubPatternType::NamedKeys => {}
            ScrubPatternType::SensitiveKeys => {
                let names_secret = compiled.regex.as_ref().is_some_and(|re| re.is_match(key));
                let hides = names_secret
                    && matches!(
                        sensitive_key_numbers(key, &serde_json::Value::Number(number.clone())),
                        HiddenNumbers::Written(ref written) if written.contains(&text)
                    );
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
                // A custom pattern reads a number only under a key it names, as a log rule does.
                if compiled.rule.pattern_type == ScrubPatternType::Custom
                    && !compiled.keys.matches(key)
                {
                    continue;
                }
                let (scrubbed, changed) = scrub_value_under_keys(
                    &result,
                    &[key],
                    HeldValue::Number,
                    compiled,
                    project_id,
                    secret,
                );
                if changed > 0 && scrubbed != result {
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
        attribute_keys: Vec::new(),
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

pub(super) fn scrub_string_with_rule_recording(
    input: &str,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    mut recorded_addresses: Option<&mut Vec<(String, String)>>,
) -> (String, u64) {
    let matched_ranges = scrub_ranges(input, compiled);

    if matched_ranges.is_empty() {
        return (input.to_string(), 0);
    }

    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut count = 0u64;
    for (start, end) in matched_ranges {
        if start < last {
            continue;
        }
        out.push_str(&input[last..start]);
        let rep = apply_rule_action_recording(
            &input[start..end],
            compiled,
            project_id,
            secret,
            recorded_addresses.as_deref_mut(),
        );
        out.push_str(&rep);
        last = end;
        count += 1;
    }
    if count == 0 {
        return (input.to_string(), 0);
    }
    out.push_str(&input[last..]);
    (out, count)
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

pub(super) fn flush_value_counts(
    counts: HashMap<String, u64>,
    project_id: &str,
    signal: &str,
    service_id: &str,
    service_version: &str,
    now: DateTime<Utc>,
    sidecars: &mut ScrubSidecars,
) {
    let hour = truncate_hour_str(now);
    let now_str = format_ch_datetime(now);
    for (rule_id, value_count) in counts {
        sidecars.value_counts.push(ScrubRuleValueCountV1 {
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
        Ok(compile_scrub_rules(rules))
    }

    /// Scrubs a `LogItemV3` in place and records value-count sidecars.
    pub fn scrub_log(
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
        let capture_addresses = sidecars.captures_addresses();
        let mut recorded_addresses: Vec<(String, String)> = Vec::new();
        let mut counts: HashMap<String, u64> = HashMap::new();
        let service_version = log
            .attributes
            .get("resource.service.version")
            .cloned()
            .unwrap_or_default();
        // The attributes holding the log's own session id, which its column keeps (#8924).
        let correlation_keys = correlation_id_attribute_keys(&log.attributes, &log.session_id, "");

        // The Sensitive Attribute Keys rules read the keys of a body that is the JSON text of a
        // list or a map before any rule changes its text, whatever their scope says (#6513): every
        // text under a key that looks secret is hidden, inside a JSON text a string of it holds
        // too (#8993).
        for compiled in
            rules.iter().filter(|compiled| {
                compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys
                    && compiled.rule.service_id.as_ref().is_none_or(|service| {
                        service.is_empty() || service == &log.primary_entity_id
                    })
            })
        {
            if let Some(body) = log.body.as_mut() {
                let (scrubbed, n) =
                    hide_json_secrets(body, compiled, &log.project_id, encryption_secret);
                if n > 0 {
                    *body = scrubbed;
                    record_value_count(&mut counts, &compiled.rule.id, n);
                }
            }
        }

        for compiled in rules {
            if let Some(svc_scope) = &compiled.rule.service_id {
                if !svc_scope.is_empty() && svc_scope != &log.primary_entity_id {
                    continue;
                }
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
                    let (scrubbed, n) = scrub_string_with_rule_recording(
                        body,
                        compiled,
                        &log.project_id,
                        encryption_secret,
                        capture_addresses.then_some(&mut recorded_addresses),
                    );
                    if n > 0 {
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
                    let changed_n: u64 = if compiled.rule.pattern_type
                        == ScrubPatternType::NamedKeys
                    {
                        if compiled.keys.matches(k) && !v.is_empty() {
                            *v = apply_scrub_action(
                                v,
                                &compiled.rule,
                                &log.project_id,
                                encryption_secret,
                            );
                            1
                        } else {
                            0
                        }
                    } else if compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys {
                        if compiled.regex.as_ref().is_some_and(|re| re.is_match(k)) && !v.is_empty()
                        {
                            *v = apply_scrub_action(
                                v,
                                &compiled.rule,
                                &log.project_id,
                                encryption_secret,
                            );
                            1
                        } else {
                            // The secrets under the keys of a JSON text it holds (#8993).
                            let (scrubbed, n) =
                                hide_json_secrets(v, compiled, &log.project_id, encryption_secret);
                            if n > 0 {
                                *v = scrubbed;
                            }
                            n
                        }
                    } else {
                        if !compiled.keys.is_empty() && !compiled.keys.matches(k) {
                            continue;
                        }
                        let (scrubbed, n) = scrub_value_under_key_recording(
                            v,
                            Some(k.as_str()),
                            HeldValue::Text,
                            compiled,
                            &log.project_id,
                            encryption_secret,
                            capture_addresses.then_some(&mut recorded_addresses),
                        );
                        if n > 0 {
                            *v = scrubbed;
                        }
                        n
                    };

                    if changed_n > 0 {
                        record_value_count(&mut counts, &compiled.rule.id, changed_n);
                    }
                }
            }
        }

        for (tok, addr) in recorded_addresses {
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
            &service_version,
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
        Ok(compile_scrub_rules(rules))
    }

    /// Scrubs a `SpanItemV3` (name, attributes, event attributes, link attributes) in place.
    pub fn scrub_span(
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
        let capture_addresses = sidecars.captures_addresses();
        let mut recorded_addresses: Vec<(String, String)> = Vec::new();
        let mut counts: HashMap<String, u64> = HashMap::new();
        let service_version = span
            .attributes
            .get("resource.service.version")
            .cloned()
            .unwrap_or_default();
        // The span's own attributes holding its session id or, on an AI call, its conversation
        // id: what its columns keep (#8924). The conversation id column is read once the span is
        // scrubbed, from what this keeps, so it is read here as it will be.
        let conversation_id = if span.llm_conversation_id.is_empty() {
            llm_conversation_id_of(&span.attributes)
        } else {
            span.llm_conversation_id.clone()
        };
        let correlation_keys =
            correlation_id_attribute_keys(&span.attributes, &span.session_id, &conversation_id);

        for compiled in rules {
            if let Some(svc_scope) = &compiled.rule.service_id {
                if !svc_scope.is_empty() && svc_scope != &span.primary_entity_id {
                    continue;
                }
            }
            let reads = SpanFieldsRead::of(&compiled.rule);
            // A key-targeted rule reads keys, never free text.
            let reads_text = !matches!(
                compiled.rule.pattern_type,
                ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
            );
            let mut scrub_text = |text: &mut String| {
                let (scrubbed, n) = scrub_string_with_rule_recording(
                    text,
                    compiled,
                    &span.project_id,
                    encryption_secret,
                    capture_addresses.then_some(&mut recorded_addresses),
                );
                if n > 0 {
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
                    let n = scrub_kv_value(
                        k,
                        k,
                        HeldValue::Text,
                        v,
                        compiled,
                        &span.project_id,
                        encryption_secret,
                        capture_addresses.then_some(&mut recorded_addresses),
                    );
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
            let reads_values = !matches!(
                compiled.rule.pattern_type,
                ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
            );
            let mut maps: Vec<(String, &mut serde_json::Map<String, serde_json::Value>)> =
                Vec::new();
            if reads.attributes {
                maps.extend(
                    span.links
                        .iter_mut()
                        .filter_map(|link| link.get_mut("attributes"))
                        .filter_map(serde_json::Value::as_object_mut)
                        .map(|attributes| (String::new(), attributes)),
                );
            }
            // Event attributes (e.g. exception.message / exception.stacktrace)
            if reads.events {
                for event in &mut span.events {
                    let prefix = format!(
                        "{}.",
                        event
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                    );
                    if let Some(attributes) = event
                        .get_mut("attributes")
                        .and_then(serde_json::Value::as_object_mut)
                    {
                        maps.push((prefix, attributes));
                    }
                }
            }
            for (prefix, attrs_obj) in maps {
                for (k, val) in attrs_obj.iter_mut() {
                    let prefixed;
                    let read_under: &str = if reads_under_key && !prefix.is_empty() {
                        prefixed = format!("{prefix}{k}");
                        &prefixed
                    } else {
                        k
                    };
                    let nested = val.is_array() || val.is_object();
                    if !reads_values && (nested || val.is_number()) {
                        let numbers = match compiled.rule.pattern_type {
                            ScrubPatternType::NamedKeys if compiled.keys.matches(k) => {
                                Some(HiddenNumbers::All)
                            }
                            ScrubPatternType::SensitiveKeys
                                if compiled.regex.as_ref().is_some_and(|re| re.is_match(k)) =>
                            {
                                Some(sensitive_key_numbers(k, val))
                            }
                            ScrubPatternType::SensitiveKeys if nested => {
                                let (scrubbed, n) = hide_json_secrets(
                                    &val.to_string(),
                                    compiled,
                                    &span.project_id,
                                    encryption_secret,
                                );
                                if let Some(read) = (n > 0)
                                    .then(|| serde_json::from_str(&scrubbed).ok())
                                    .flatten()
                                {
                                    *val = read;
                                    record_value_count(&mut counts, &compiled.rule.id, n);
                                }
                                None
                            }
                            _ => None,
                        };
                        if let Some(numbers) = numbers {
                            let n = hide_texts_of_value(
                                val,
                                &numbers,
                                &compiled.rule,
                                &span.project_id,
                                encryption_secret,
                            );
                            if n > 0 {
                                record_value_count(&mut counts, &compiled.rule.id, n);
                            }
                        }
                        continue;
                    }
                    let (mut owned, held) = match val {
                        serde_json::Value::String(text) => (text.clone(), HeldValue::Text),
                        serde_json::Value::Number(number)
                            if reads_under_key
                                || (compiled.rule.pattern_type == ScrubPatternType::Custom
                                    && compiled.keys.matches(k)) =>
                        {
                            (number.to_string(), HeldValue::Number)
                        }
                        serde_json::Value::Array(_) | serde_json::Value::Object(_)
                            if reads_values =>
                        {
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
                        capture_addresses.then_some(&mut recorded_addresses),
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

        for (tok, addr) in recorded_addresses {
            sidecars.record_hashed_address(&span.project_id, &tok, &addr, now);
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
            &service_version,
            now,
            sidecars,
        );
    }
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

/// What a Sensitive Attribute Keys rule hides of a text no secret key names - an attribute's
/// value, an event's text, a log body - and how many texts it hid: when the text is the JSON text
/// of a list or a map, the texts under each key inside it that names a secret, a key inside an OTLP
/// `{key, value}` pair naming its value, and the JSON texts its strings hold read the same way
/// (`hideUnderSensitiveKeys`, #8993, #6513). Any other text is kept as it is.
pub(super) fn hide_json_secrets(
    text: &str,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
) -> (String, u64) {
    let is_sensitive_key = |key: &str| compiled.regex.as_ref().is_some_and(|re| re.is_match(key));
    let mut hide_text = |text: &str| apply_scrub_action(text, &compiled.rule, project_id, secret);
    let mut rule = JsonKeysRule::new(&is_sensitive_key, &mut hide_text);
    let scrubbed = hide_under_sensitive_keys(text, &mut rule);
    let hidden = rule.hidden();
    (scrubbed, hidden)
}

/// Which numbers of a value a rule of keys hides.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum HiddenNumbers {
    /// Every one: a Named Attributes rule hides the whole value of what it names.
    All,
    /// Those written as one of these: what Data Security finds sensitive data in (#11565).
    Written(HashSet<String>),
}

/// The longest JSON text of a list or a map read for the numbers in it: what a scan reads of a
/// value (`MAX_STORED_TEXT_LENGTH`), in UTF-16 code units.
pub(super) const MAX_STORED_TEXT_LENGTH: usize = 64 * 1024;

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

/// The numbers of a value under a key that looks secret a Sensitive Attribute Keys rule hides
/// (`findSensitiveKeyNumbers`, #11565): a number Data Security finds sensitive data in, read as
/// the field it classifies - a card's or an SSN's digits - and in a list or a map the numbers a
/// finding in its JSON text is on, or every one of them under a key that names a type found by its
/// name alone. An AI call's token counts, a count, a timestamp stay the numbers they are.
pub(super) fn sensitive_key_numbers(key: &str, value: &serde_json::Value) -> HiddenNumbers {
    let read_key = first_utf16_units(key, MAX_FIELD_PATH_LENGTH);
    let mut written = HashSet::new();
    match value {
        serde_json::Value::Number(number) => {
            let is_sensitive = number
                .as_f64()
                .filter(|value| value.is_finite())
                .is_some_and(|value| {
                    !classify_field(read_key, &[FieldValue::Number(value)], Scanner::built_in())
                        .is_empty()
                });
            if is_sensitive {
                written.insert(number.to_string());
            }
        }
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            let stored = value.to_string();
            let numbers: Vec<(usize, usize)> = json_text_parts(&stored)
                .unwrap_or_default()
                .into_iter()
                .filter(|part| part.kind == JsonTextPartKind::Number)
                .map(|part| (part.start, part.end))
                .collect();
            if numbers.is_empty() {
                return HiddenNumbers::Written(written);
            }
            let hinted = hinted_data_type_ids(JsString::from(read_key).as_js(), &[]);
            if hinted
                .iter()
                .any(|id| built_in_data_type(id).is_some_and(|info| info.is_found_by_name))
            {
                return HiddenNumbers::All;
            }
            let text = first_utf16_units(&stored, MAX_STORED_TEXT_LENGTH);
            let options = TextScanOptions {
                hinted_data_type_ids: &hinted,
                recognized: &[],
            };
            let found: Vec<(usize, usize)> =
                find_sensitive_values_with(text, Scanner::built_in(), &options)
                    .into_iter()
                    .map(|found| (found.start, found.end))
                    .collect();
            for (start, end) in utf16_ranges_to_bytes(text, &found) {
                for &(number_start, number_end) in &numbers {
                    if start < number_end && number_start < end {
                        written.insert(stored[number_start..number_end].to_string());
                    }
                }
            }
        }
        _ => {}
    }
    HiddenNumbers::Written(written)
}

/// Every text of `value` hidden with the rule's action - a map's keys as they are - and each
/// number `numbers` names written as the rule's text, in place; how many pieces it hid.
pub(super) fn hide_texts_of_value(
    value: &mut serde_json::Value,
    numbers: &HiddenNumbers,
    rule: &ScrubRule,
    project_id: &str,
    secret: &str,
) -> u64 {
    match value {
        serde_json::Value::String(text) if !text.is_empty() => {
            *text = apply_scrub_action(text, rule, project_id, secret);
            1
        }
        serde_json::Value::Number(number) => {
            let written = number.to_string();
            let hides = match numbers {
                HiddenNumbers::All => true,
                HiddenNumbers::Written(texts) => texts.contains(&written),
            };
            if !hides {
                return 0;
            }
            *value =
                serde_json::Value::String(apply_scrub_action(&written, rule, project_id, secret));
            1
        }
        serde_json::Value::Array(items) => items
            .iter_mut()
            .map(|item| hide_texts_of_value(item, numbers, rule, project_id, secret))
            .sum(),
        serde_json::Value::Object(map) => map
            .values_mut()
            .map(|item| hide_texts_of_value(item, numbers, rule, project_id, secret))
            .sum(),
        _ => 0,
    }
}

fn snapshot_span_user_values(span: &SpanItemV3) -> Vec<String> {
    let mut values: Vec<String> = SPAN_USER_VAULT_ATTRIBUTE_KEYS
        .iter()
        .map(|key| span.attributes.get(*key).cloned().unwrap_or_default())
        .collect();
    values.push(span.llm_user_id.clone().unwrap_or_default());
    values
}

/// One rule over an attribute's value `v`, in place, and how many pieces it hid: a key-targeted
/// rule reads the key `k`, a pattern rule the value - a text, a number's text or a list's or a
/// map's JSON text (`held`) - as the key it is read under says (`read_under`: `k`, or an event's
/// name before it, #11383).
#[allow(clippy::too_many_arguments)]
pub(super) fn scrub_kv_value(
    k: &str,
    read_under: &str,
    held: HeldValue,
    v: &mut String,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    recorded_addresses: Option<&mut Vec<(String, String)>>,
) -> u64 {
    if v.is_empty() {
        return 0;
    }
    match compiled.rule.pattern_type {
        ScrubPatternType::NamedKeys => {
            if compiled.keys.matches(k) {
                *v = apply_scrub_action(v, &compiled.rule, project_id, secret);
                1
            } else {
                0
            }
        }
        ScrubPatternType::SensitiveKeys => {
            if compiled.regex.as_ref().is_some_and(|re| re.is_match(k)) {
                *v = apply_scrub_action(v, &compiled.rule, project_id, secret);
                1
            } else {
                // The secrets under the keys of a JSON text it holds (#8993).
                let (scrubbed, n) = hide_json_secrets(v, compiled, project_id, secret);
                if n > 0 {
                    *v = scrubbed;
                }
                n
            }
        }
        _ => {
            if !compiled.keys.is_empty() && !compiled.keys.matches(k) {
                return 0;
            }
            let (scrubbed, n) = scrub_value_under_key_recording(
                v,
                Some(read_under),
                held,
                compiled,
                project_id,
                secret,
                recorded_addresses,
            );
            if n > 0 {
                *v = scrubbed;
            }
            n
        }
    }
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

        // replay_keys_read_apart deduplicates keys naming identical data types.
        let apart = replay_keys_read_apart(&["phone", "tel", "", "email", "ssn"]);
        assert!(apart.len() >= 2);

        // Empty and oversized values.
        let empty = scrub_replay_text("", None, &[], &filtered, "proj-1", "sec");
        assert_eq!(empty, ReplayValueScrub::default());
        let big = "a".repeat(MAX_REPLAY_SCANNED_TEXT_UNITS + 10);
        let oversized = scrub_replay_text(&big, None, &[], &filtered, "proj-1", "sec");
        assert!(oversized.is_oversized);

        // Email in free text & phone under key/also_keys.
        let email_res = scrub_replay_text(
            "contact alice@example.com now",
            Some("comment"),
            &[],
            &filtered,
            "proj-1",
            "sec",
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
            &filtered,
            "proj-1",
            "sec",
        );
        assert!(phone_res.changes >= 1);

        // scrub_replay_value_for_key hits SensitiveKeys by key or also_keys, else delegates.
        let by_key =
            scrub_replay_value_for_key("user_password", "hunter2", &[], &filtered, "proj-1", "sec");
        assert_eq!(by_key.changes, 1);
        assert_ne!(by_key.scrubbed.as_deref(), Some("hunter2"));

        let by_also = scrub_replay_value_for_key(
            "value",
            "tok-xyz",
            &["auth_token".to_string()],
            &filtered,
            "proj-1",
            "sec",
        );
        assert_eq!(by_also.changes, 1);

        let delegated =
            scrub_replay_value_for_key("note", "bob@example.com", &[], &filtered, "proj-1", "sec");
        assert_eq!(delegated.changes, 1);

        // scrub_replay_number: phone under phone key, custom under matching vs non-matching key,
        // sensitive key with sensitive digits, and unchanged normal number.
        let phone_num = serde_json::Number::from(4_155_550_199_u64);
        let (scrubbed_phone, ch_phone) =
            scrub_replay_number("phone", &phone_num, &filtered, "proj-1", "sec");
        assert!(scrubbed_phone.is_some() && ch_phone >= 1);

        let pin_num = serde_json::Number::from(123_456_u64);
        let (scrubbed_pin, ch_pin) =
            scrub_replay_number("pin_code", &pin_num, &filtered, "proj-1", "sec");
        assert!(scrubbed_pin.is_some() && ch_pin >= 1);
        let (unmatched_pin, _) = scrub_replay_number("count", &pin_num, &filtered, "proj-1", "sec");
        assert!(unmatched_pin.is_none());

        let ssn_num = serde_json::Number::from(123_456_789_u64);
        let _ = scrub_replay_number("user_ssn_secret", &ssn_num, &filtered, "proj-1", "sec");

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
}
