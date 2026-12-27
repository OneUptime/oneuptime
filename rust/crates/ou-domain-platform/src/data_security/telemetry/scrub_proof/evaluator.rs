//! ClickHouse sample loading and live scrub-rule proof evaluation.

use super::*;
use crate::data_security::content_scan::model_files::{
    model_rereads_read_async, server_model_rereads_for_setup,
};
use crate::data_security::content_scan::setup::ScanSetup;
use crate::data_security::telemetry::occurrences::{
    build_occurrence_matcher_with_model, build_telemetry_occurrence_statement,
    get_occurrence_read_limit, get_occurrence_window, plan_occurrence_read, OccurrencePairsColumn,
    OccurrencePlan, OccurrenceRead, OccurrenceStatementInput,
};
use crate::data_security::telemetry::scanner::{
    from_raw_json_value, read_events, read_pairs, read_telemetry_record_values, read_text,
    TelemetryReadWindow, TelemetrySampleCaps, TelemetrySampleSource,
};
use crate::data_security::telemetry_scrub_coverage::{
    scrub_rule_fingerprint, ScrubRuleFingerprintInput,
};
use crate::data_security::telemetry_scrub_target::{ScrubRuleSignal, ScrubbedField};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_data_classifier::data_confidence::DataConfidence;
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::field_classifier::{classify_field_with, FieldOptions, ModelRecognitions};
use ou_data_classifier::field_name_hints::hinted_data_type_ids;
use ou_data_classifier::js::JsString;
use ou_data_classifier::ner_model::ModelRereads;
use ou_data_classifier::FieldValue;
use ou_database_agent::js::js_trim;
use ou_database_agent::rows::js_date_parse;
use ou_db_ch::{ClickHouseClient, QuerySettings, SettingValue, Statement, TimeoutOverflowMode};
use ou_telemetry::otlp_codec::{LogItemV3, ScalarEntityKeys, SentAttributes, SpanItemV3};
use ou_telemetry::pipelines::{
    compile_scrub_rules, scrub_replay_tags, CompiledScrubRule, LogScrubRuleService,
    ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule, ScrubSidecars,
    TraceScrubRuleService,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Checks if a plan can be proven on ClickHouse records (`isProvablePlan`).
pub(super) fn is_provable_plan(plan: &OccurrencePlan) -> bool {
    match plan.source {
        TelemetrySampleSource::Logs
        | TelemetrySampleSource::Traces
        | TelemetrySampleSource::AiConversations
        | TelemetrySampleSource::Exceptions
        | TelemetrySampleSource::RumLogs
        | TelemetrySampleSource::RumSpans => true,
        TelemetrySampleSource::RumSessions => matches!(
            plan.read,
            OccurrenceRead::Pairs {
                column: OccurrencePairsColumn::Tags,
                ..
            }
        ),
        TelemetrySampleSource::Metrics => false,
    }
}

pub(super) fn empty_proof(
    fingerprint: String,
    places: Vec<StoredScrubRuleProofPlace>,
    now: DateTime<Utc>,
) -> StoredScrubRuleProof {
    StoredScrubRuleProof {
        version: SCRUB_RULE_PROOF_VERSION,
        proven_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        fingerprint,
        places,
        finding_records_read: 0,
        records_read: 0,
        values_with_data: 0,
        values_still_with_data: 0,
        other_values: 0,
        other_values_changed: 0,
    }
}

pub(super) fn failed_outcome(
    proof: StoredScrubRuleProof,
    failure: ScrubProofFailure,
) -> ScrubProofOutcome {
    ScrubProofOutcome {
        proof,
        covers: false,
        overreach: 0.0,
        failure: Some(failure),
    }
}

pub(super) fn place_of(finding: &ScrubProofFinding<'_>) -> StoredScrubRuleProofPlace {
    StoredScrubRuleProofPlace {
        data_type_id: finding.data_type_id.to_string(),
        location: finding.location.to_string(),
        kind: finding.kind.to_string(),
        finding_id: finding.finding_id.map(str::to_string),
    }
}

pub(super) fn proof_query_settings() -> QuerySettings {
    let mut additional = BTreeMap::new();
    additional.insert(
        "max_result_bytes".to_string(),
        SettingValue::Int(64 * 1024 * 1024),
    );
    QuerySettings {
        max_execution_time_secs: Some(20),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        additional_settings: additional,
        ..QuerySettings::default()
    }
}

/// Cache of ClickHouse statements executed during one finding's proof loop
/// (`readEachStatementOnce`).
#[derive(Debug, Default)]
pub struct ProofRowCache {
    cached: HashMap<String, Result<Vec<Map<String, Value>>, String>>,
}

impl ProofRowCache {
    pub(super) async fn query(
        &mut self,
        clickhouse: &ClickHouseClient,
        source: TelemetrySampleSource,
        statement: &Statement,
    ) -> Result<Vec<Map<String, Value>>, String> {
        let key = format!(
            "{}|{}|{:?}",
            source.as_str(),
            statement.sql,
            statement.params
        );
        if let Some(existing) = self.cached.get(&key) {
            return existing.clone();
        }
        let settings = proof_query_settings();
        let res = clickhouse
            .query_statement_json_values(statement, &settings)
            .await
            .map(|rows| {
                rows.into_iter()
                    .filter_map(|v| match v {
                        Value::Object(map) => Some(map),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .map_err(|e| e.to_string());
        self.cached.insert(key, res.clone());
        res
    }
}

pub(super) fn row_identity_key(row: &Map<String, Value>) -> String {
    json!([
        row.get("recordTime").cloned().unwrap_or(Value::Null),
        read_text(row.get("readLogId")),
        read_text(row.get("readTraceId")),
        read_text(row.get("readSpanId")),
        read_text(row.get("readSessionId")),
    ])
    .to_string()
}

pub(super) struct LoadedProofRows {
    pub(super) rows: Vec<Map<String, Value>>,
    pub(super) finding_records_read: u64,
}

pub(super) struct ProofRowLoadRequest<'a> {
    pub(super) clickhouse: &'a ClickHouseClient,
    pub(super) project_id: Uuid,
    pub(super) plan: &'a OccurrencePlan,
    pub(super) owner_id: &'a str,
    pub(super) finding: &'a ScrubProofFinding<'a>,
    pub(super) caps: TelemetrySampleCaps,
    pub(super) now: DateTime<Utc>,
}

pub(super) struct ScrubRowContext<'a> {
    pub(super) project_id: &'a str,
    pub(super) owner_id: &'a str,
    pub(super) source: TelemetrySampleSource,
    pub(super) signal: ScrubRuleSignal,
    pub(super) compiled: &'a CompiledScrubRule,
    pub(super) place_key: Option<&'a str>,
    pub(super) encryption_secret: &'a str,
}

pub(super) struct PlaceCountRequest<'a> {
    pub(super) clickhouse: &'a ClickHouseClient,
    pub(super) project_id: Uuid,
    pub(super) finding: &'a ScrubProofFinding<'a>,
    pub(super) setup: &'a ScanSetup,
    pub(super) plan: &'a OccurrencePlan,
    pub(super) owner_id: &'a str,
    pub(super) now: DateTime<Utc>,
}

pub(super) struct ScrubProofRequest<'a> {
    pub(super) clickhouse: &'a ClickHouseClient,
    pub(super) project_id: Uuid,
    pub(super) rule: &'a ScrubProofRule<'a>,
    pub(super) finding: &'a ScrubProofFinding<'a>,
    pub(super) setup: &'a ScanSetup,
    pub(super) owner_id: Option<&'a str>,
    pub(super) encryption_secret: &'a str,
    pub(super) now: DateTime<Utc>,
}

pub(super) async fn load_proof_rows(
    req: &ProofRowLoadRequest<'_>,
    cache: &mut ProofRowCache,
) -> Option<LoadedProofRows> {
    let ProofRowLoadRequest {
        clickhouse,
        project_id,
        plan,
        owner_id,
        finding,
        caps,
        now,
    } = *req;
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let mut finding_records_read = 0u64;

    if !finding.sample_records.is_empty() {
        let times: Vec<i64> = finding
            .sample_records
            .iter()
            .filter_map(|r| js_date_parse(&r.time))
            .collect();
        if let (Some(&min_ms), Some(&max_ms)) = (times.iter().min(), times.iter().max()) {
            if let (Some(since), Some(until)) = (
                DateTime::<Utc>::from_timestamp_millis(min_ms),
                DateTime::<Utc>::from_timestamp_millis(max_ms.saturating_add(1)),
            ) {
                let stmt = build_telemetry_occurrence_statement(&OccurrenceStatementInput {
                    window: TelemetryReadWindow {
                        project_id,
                        since,
                        until,
                    },
                    plan,
                    owner_id,
                    limit: get_occurrence_read_limit(plan, finding.sample_records),
                    caps,
                    records: finding.sample_records,
                    prefilter: None,
                    service_version: None,
                    reads_service_version: false,
                });
                let kept_rows = match cache.query(clickhouse, plan.source, &stmt).await {
                    Ok(r) => r,
                    Err(error) => {
                        tracing::warn!(%project_id, owner_id, location = finding.location, %error, "DataSecurity: could not read kept records for scrub proof");
                        return None;
                    }
                };
                for row in kept_rows {
                    let key = row_identity_key(&row);
                    if seen.insert(key) {
                        rows.push(row);
                        finding_records_read += 1;
                    }
                }
            }
        }
    }

    let (since, until) = get_occurrence_window(now);
    let stmt = build_telemetry_occurrence_statement(&OccurrenceStatementInput {
        window: TelemetryReadWindow {
            project_id,
            since,
            until,
        },
        plan,
        owner_id,
        limit: get_occurrence_read_limit(plan, &[]),
        caps,
        records: &[],
        prefilter: None,
        service_version: None,
        reads_service_version: false,
    });
    let recent_rows = match cache.query(clickhouse, plan.source, &stmt).await {
        Ok(r) => r,
        Err(error) => {
            tracing::warn!(%project_id, owner_id, location = finding.location, %error, "DataSecurity: could not read recent records for scrub proof");
            return None;
        }
    };
    for row in recent_rows {
        let key = row_identity_key(&row);
        if seen.insert(key) {
            rows.push(row);
        }
    }

    Some(LoadedProofRows {
        rows,
        finding_records_read,
    })
}

pub(super) fn compile_proof_rule(rule: &ScrubProofRule<'_>) -> Option<CompiledScrubRule> {
    let pattern_type: ScrubPatternType =
        serde_json::from_value(json!(js_trim(rule.pattern_type))).ok()?;
    let scrub_action: ScrubActionType =
        serde_json::from_value(json!(js_trim(rule.scrub_action))).ok()?;
    let fields_to_scrub: ScrubFieldsTarget = if js_trim(rule.fields_to_scrub).is_empty() {
        ScrubFieldsTarget::default()
    } else {
        serde_json::from_value(json!(js_trim(rule.fields_to_scrub))).ok()?
    };
    compile_scrub_rules(vec![ScrubRule {
        id: "00000000-0000-4000-8000-000000000000".to_string(),
        name: String::new(),
        pattern_type,
        custom_regex: rule.custom_regex.map(str::to_string),
        scrub_action,
        fields_to_scrub,
        service_id: (!rule.service_id.is_empty()).then(|| rule.service_id.to_string()),
        service_name: None,
        attribute_keys: rule.attribute_keys.to_vec(),
        sort_order: 0,
    }])
    .into_iter()
    .next()
}

/// Checks whether `value` could have been sent as a finite JSON number (`readAsSentNumber`).
pub fn read_as_sent_number(value: &str) -> Option<serde_json::Number> {
    if value.is_empty() || value.len() > 90 {
        return None;
    }
    let bytes = value.as_bytes();
    let mut i = 0usize;
    if bytes.first() == Some(&b'-') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'0' {
        i += 1;
    } else if bytes[i].is_ascii_digit() {
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i - start > 41 {
            return None;
        }
    } else {
        return None;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start || i - start > 40 {
            return None;
        }
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start || i - start > 3 {
            return None;
        }
    }
    if i != bytes.len() {
        return None;
    }
    let parsed: f64 = value.parse().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    // Check JS round-trip string equivalence for integers and floats.
    if let Ok(int_val) = value.parse::<i64>() {
        if int_val.to_string() == value {
            return Some(serde_json::Number::from(int_val));
        }
    }
    if parsed.to_string() == value {
        return serde_json::Number::from_f64(parsed);
    }
    None
}

pub(super) fn empty_span(project_id: &str, owner_id: &str) -> SpanItemV3 {
    SpanItemV3 {
        id: String::new(),
        created_at: String::new(),
        project_id: project_id.to_string(),
        primary_entity_id: owner_id.to_string(),
        primary_entity_type: None,
        start_time: String::new(),
        end_time: String::new(),
        start_time_unix_nano: 0,
        duration_unix_nano: 0,
        end_time_unix_nano: 0,
        trace_id: String::new(),
        span_id: String::new(),
        session_id: String::new(),
        parent_span_id: None,
        trace_state: None,
        attributes: BTreeMap::new(),
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        events: Vec::new(),
        links: Vec::new(),
        status_code: None,
        status_message: None,
        name: None,
        kind: None,
        has_exception: false,
        is_root_span: false,
        is_entry_span: false,
        is_llm_span: false,
        llm_system: None,
        llm_operation: None,
        llm_request_model: None,
        llm_response_model: None,
        llm_agent_name: None,
        llm_tool_name: None,
        llm_input_tokens: 0,
        llm_output_tokens: 0,
        llm_total_tokens: 0,
        llm_cost: 0.0,
        llm_conversation_id: String::new(),
        llm_user_id: None,
        llm_user_email: None,
        llm_team: None,
        llm_call_kind: String::new(),
        llm_issues: Vec::new(),
        llm_failed_without_status: false,
        llm_user_message_preview: String::new(),
        retention_date: String::new(),
    }
}

pub(super) fn empty_log(project_id: &str, owner_id: &str) -> LogItemV3 {
    LogItemV3 {
        id: String::new(),
        created_at: String::new(),
        project_id: project_id.to_string(),
        primary_entity_id: owner_id.to_string(),
        primary_entity_type: None,
        time: String::new(),
        time_unix_nano: 0,
        severity_text: String::new(),
        severity_number: 0,
        attributes: BTreeMap::new(),
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        trace_id: None,
        span_id: None,
        session_id: String::new(),
        body: None,
        observed_time_unix_nano: None,
        dropped_attributes_count: None,
        flags: None,
        retention_date: String::new(),
    }
}

/// Checks whether a rule hides a numeric attribute value sent as a JSON number (`#11565`).
pub(super) fn rule_keeps_number_at_key(
    project_id: &str,
    owner_id: &str,
    compiled: &CompiledScrubRule,
    place_key: &str,
    number: &serde_json::Number,
    encryption_secret: &str,
) -> bool {
    let mut check_rule = compiled.rule.clone();
    check_rule.fields_to_scrub = ScrubFieldsTarget::Attributes;
    let Some(recompiled) = compile_scrub_rules(vec![check_rule]).into_iter().next() else {
        return true;
    };
    let mut span = empty_span(project_id, owner_id);
    let mut attrs = Map::new();
    attrs.insert(place_key.to_string(), Value::Number(number.clone()));
    span.links.push(json!({ "attributes": attrs }));
    let mut sidecars = ScrubSidecars::default();
    TraceScrubRuleService::scrub_span(
        &mut span,
        &[recompiled],
        encryption_secret,
        Utc::now(),
        &mut sidecars,
    );
    span.links
        .first()
        .and_then(|l| l.get("attributes"))
        .and_then(|a| a.get(place_key))
        .is_some_and(|v| v == &Value::Number(number.clone()))
}

pub(super) fn pairs_to_json(map: &BTreeMap<String, String>) -> Value {
    Value::Array(
        map.iter()
            .map(|(k, v)| Value::Array(vec![Value::String(k.clone()), Value::String(v.clone())]))
            .collect(),
    )
}

pub(super) fn scrub_row_for_proof(
    ctx: &ScrubRowContext<'_>,
    row: &Map<String, Value>,
) -> Map<String, Value> {
    let ScrubRowContext {
        project_id,
        owner_id,
        source,
        signal,
        compiled,
        place_key,
        encryption_secret,
    } = *ctx;
    let mut out = row.clone();
    let pairs_key = if source == TelemetrySampleSource::RumSessions {
        "readTags"
    } else {
        "readAttributes"
    };
    let orig_attrs: BTreeMap<String, String> = read_pairs(row.get(pairs_key)).into_iter().collect();

    if source == TelemetrySampleSource::RumSessions {
        let mut scrubbed = scrub_replay_tags(
            &orig_attrs,
            std::slice::from_ref(compiled),
            project_id,
            owner_id,
            encryption_secret,
        );
        if let Some(key) = place_key {
            if let Some(orig) = orig_attrs.get(key) {
                if let Some(num) = read_as_sent_number(orig) {
                    if rule_keeps_number_at_key(
                        project_id,
                        owner_id,
                        compiled,
                        key,
                        &num,
                        encryption_secret,
                    ) {
                        scrubbed.insert(key.to_string(), orig.clone());
                    }
                }
            }
        }
        out.insert("readTags".to_string(), pairs_to_json(&scrubbed));
        return out;
    }

    if signal == ScrubRuleSignal::Log {
        let mut log = empty_log(project_id, owner_id);
        log.attributes = orig_attrs.clone();
        if let Some(body) = row.get("readBody").and_then(Value::as_str) {
            log.body = Some(body.to_string());
        }
        let mut sidecars = ScrubSidecars::default();
        LogScrubRuleService::scrub_log(
            &mut log,
            std::slice::from_ref(compiled),
            encryption_secret,
            Utc::now(),
            &mut sidecars,
        );
        if let Some(key) = place_key {
            if let Some(orig) = orig_attrs.get(key) {
                if let Some(num) = read_as_sent_number(orig) {
                    if rule_keeps_number_at_key(
                        project_id,
                        owner_id,
                        compiled,
                        key,
                        &num,
                        encryption_secret,
                    ) {
                        log.attributes.insert(key.to_string(), orig.clone());
                    }
                }
            }
        }
        out.insert("readAttributes".to_string(), pairs_to_json(&log.attributes));
        if let Some(body) = log.body {
            out.insert("readBody".to_string(), Value::String(body));
        }
        return out;
    }

    if source == TelemetrySampleSource::Exceptions {
        // An exception is a copy of its span's exception event: only rules reaching events
        // (or SensitiveKeys) apply, as in `TraceScrubEngine.scrubExceptionContent`.
        let applies = compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys
            || matches!(
                compiled.rule.fields_to_scrub,
                ScrubFieldsTarget::All | ScrubFieldsTarget::Events
            );
        if !applies {
            return out;
        }
        let mut exc_rule = compiled.rule.clone();
        exc_rule.fields_to_scrub = ScrubFieldsTarget::All;
        let Some(recompiled) = compile_scrub_rules(vec![exc_rule]).into_iter().next() else {
            return out;
        };

        let mut attrs_obj = Map::new();
        for (k, v) in &orig_attrs {
            attrs_obj.insert(k.clone(), Value::String(v.clone()));
        }
        let mut texts_obj = Map::new();
        texts_obj.insert(
            "exception.message".to_string(),
            Value::String(read_text(row.get("readMessage"))),
        );
        texts_obj.insert(
            "exception.stacktrace".to_string(),
            Value::String(read_text(row.get("readStackTrace"))),
        );

        let mut span = empty_span(project_id, owner_id);
        span.links.push(json!({ "attributes": attrs_obj }));
        span.links.push(json!({ "attributes": texts_obj }));
        let mut sidecars = ScrubSidecars::default();
        TraceScrubRuleService::scrub_span(
            &mut span,
            &[recompiled],
            encryption_secret,
            Utc::now(),
            &mut sidecars,
        );

        let mut scrubbed_attrs = BTreeMap::new();
        if let Some(map) = span
            .links
            .first()
            .and_then(|l| l.get("attributes"))
            .and_then(Value::as_object)
        {
            for (k, v) in map {
                let s = match v {
                    Value::String(t) => t.clone(),
                    other => other.to_string(),
                };
                scrubbed_attrs.insert(k.clone(), s);
            }
        }
        if let Some(key) = place_key {
            if let Some(orig) = orig_attrs.get(key) {
                if let Some(num) = read_as_sent_number(orig) {
                    if rule_keeps_number_at_key(
                        project_id,
                        owner_id,
                        compiled,
                        key,
                        &num,
                        encryption_secret,
                    ) {
                        scrubbed_attrs.insert(key.to_string(), orig.clone());
                    }
                }
            }
        }
        out.insert("readAttributes".to_string(), pairs_to_json(&scrubbed_attrs));
        if let Some(texts) = span
            .links
            .get(1)
            .and_then(|l| l.get("attributes"))
            .and_then(Value::as_object)
        {
            if row.get("readMessage").is_some_and(Value::is_string) {
                out.insert(
                    "readMessage".to_string(),
                    Value::String(read_text(texts.get("exception.message"))),
                );
            }
            if row.get("readStackTrace").is_some_and(Value::is_string) {
                out.insert(
                    "readStackTrace".to_string(),
                    Value::String(read_text(texts.get("exception.stacktrace"))),
                );
            }
        }
        return out;
    }

    // Traces / AI Conversations / RUM Spans
    let mut span = empty_span(project_id, owner_id);
    span.attributes = orig_attrs.clone();
    span.events = read_events(row.get("readEvents"))
        .into_iter()
        .map(|ev| {
            let mut ev_attrs = Map::new();
            for (k, raw) in ev.attributes {
                ev_attrs.insert(k, Value::String(from_raw_json_value(&raw)));
            }
            json!({ "name": ev.name, "attributes": ev_attrs })
        })
        .collect();
    let mut sidecars = ScrubSidecars::default();
    TraceScrubRuleService::scrub_span(
        &mut span,
        std::slice::from_ref(compiled),
        encryption_secret,
        Utc::now(),
        &mut sidecars,
    );
    if let Some(key) = place_key {
        if let Some(orig) = orig_attrs.get(key) {
            if let Some(num) = read_as_sent_number(orig) {
                if rule_keeps_number_at_key(
                    project_id,
                    owner_id,
                    compiled,
                    key,
                    &num,
                    encryption_secret,
                ) {
                    span.attributes.insert(key.to_string(), orig.clone());
                }
            }
        }
    }
    out.insert(
        "readAttributes".to_string(),
        pairs_to_json(&span.attributes),
    );
    let left_events: Vec<Value> = span
        .events
        .into_iter()
        .map(|ev| {
            let name = ev
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let ev_pairs: Vec<Value> = ev
                .get("attributes")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| {
                            Value::Array(vec![
                                Value::String(k.clone()),
                                Value::String(v.to_string()),
                            ])
                        })
                        .collect()
                })
                .unwrap_or_default();
            Value::Array(vec![Value::String(name), Value::Array(ev_pairs)])
        })
        .collect();
    out.insert("readEvents".to_string(), Value::Array(left_events));
    out
}

pub(super) fn values_at(
    row: &Map<String, Value>,
    source: TelemetrySampleSource,
    caps: TelemetrySampleCaps,
    location: &str,
) -> Vec<String> {
    read_telemetry_record_values(source, row, caps)
        .into_iter()
        .filter(|v| v.location == location)
        .map(|v| v.value)
        .collect()
}

pub(super) fn is_clean_value(
    location: &str,
    value: &str,
    setup: &ScanSetup,
    model: Option<&dyn ModelRecognitions>,
) -> bool {
    let sample = [FieldValue::from(value)];
    let options = FieldOptions {
        recognitions: model,
        read_with_model: model.is_some(),
        ..FieldOptions::default()
    };
    !classify_field_with(location, &sample, &setup.scanner, &options)
        .into_iter()
        .any(|c| c.values_with_match > 0 && c.found.confidence != DataConfidence::Low)
}

pub(super) fn is_judged(model: Option<&ModelRereads>, value: Option<&str>) -> bool {
    let Some(model) = model else {
        return true;
    };
    match value {
        None => true,
        Some(v) => v.trim().is_empty() || model.is_read(v),
    }
}

pub(super) async fn count_at_place<F>(
    req: &PlaceCountRequest<'_>,
    cache: &mut ProofRowCache,
    mut proof: StoredScrubRuleProof,
    mut shared_model: Option<&mut Option<ModelRereads>>,
    scrub_row: F,
) -> ScrubProofOutcome
where
    F: Fn(&Map<String, Value>) -> Map<String, Value>,
{
    let PlaceCountRequest {
        clickhouse,
        project_id,
        finding,
        setup,
        plan,
        owner_id,
        now,
    } = *req;
    let mut owned_model = match shared_model.as_deref_mut() {
        Some(slot) => slot.take(),
        None => server_model_rereads_for_setup(finding.is_found_by_model, setup).await,
    };

    if owned_model.as_ref().is_some_and(|m| !m.is_available()) {
        if let Some(slot) = shared_model {
            *slot = owned_model;
        }
        return failed_outcome(proof, ScrubProofFailure::ModelUnavailable);
    }

    let caps =
        TelemetrySampleCaps::for_source(plan.source, Some(setup.limits.max_bytes_per_object));
    let Some(loaded) = load_proof_rows(
        &ProofRowLoadRequest {
            clickhouse,
            project_id,
            plan,
            owner_id,
            finding,
            caps,
            now,
        },
        cache,
    )
    .await
    else {
        if let Some(slot) = shared_model {
            *slot = owned_model;
        }
        return failed_outcome(proof, ScrubProofFailure::CouldNotRead);
    };

    let is_found_by_name = owned_model.is_none()
        && built_in_data_type(finding.data_type_id).is_some_and(|dt| dt.is_found_by_name)
        && hinted_data_type_ids(JsString::from(finding.location).as_js(), &setup.extra_hints)
            .iter()
            .any(|id| id == finding.data_type_id);

    proof.finding_records_read = loaded.finding_records_read;
    proof.records_read = loaded.rows.len() as u64;

    for row in &loaded.rows {
        let before = values_at(row, plan.source, caps, finding.location);
        if before.is_empty() {
            continue;
        }
        let scrubbed_row = scrub_row(row);
        let after = values_at(&scrubbed_row, plan.source, caps, finding.location);

        if let Some(m) = owned_model.take() {
            let m = model_rereads_read_async(m, before.clone()).await;
            let after_to_read: Vec<String> = {
                let matcher_before = build_occurrence_matcher_with_model(
                    finding.data_type_id,
                    finding.location,
                    setup,
                    Some(&m as &dyn ModelRecognitions),
                );
                before
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, value)| {
                        let left = after.get(idx)?;
                        (left != value && m.is_read(value) && matcher_before(value).is_some())
                            .then(|| left.clone())
                    })
                    .collect()
            };
            let m = if after_to_read.is_empty() {
                m
            } else {
                model_rereads_read_async(m, after_to_read).await
            };
            owned_model = Some(m);
        }

        let active_recognitions = owned_model.as_ref().map(|m| m as &dyn ModelRecognitions);
        let holds_the_data = build_occurrence_matcher_with_model(
            finding.data_type_id,
            finding.location,
            setup,
            active_recognitions,
        );

        for (idx, value) in before.iter().enumerate() {
            let left = after.get(idx);
            if !is_judged(owned_model.as_ref(), Some(value.as_str())) {
                continue;
            }
            if holds_the_data(value).is_some() {
                if left.map(String::as_str) != Some(value.as_str())
                    && !is_judged(owned_model.as_ref(), left.map(String::as_str))
                {
                    continue;
                }
                proof.values_with_data += 1;
                let still_holds = left.is_some_and(|l| {
                    holds_the_data(l).is_some()
                        && !(is_found_by_name && l != value && is_scrub_placeholder(l))
                });
                if still_holds {
                    proof.values_still_with_data += 1;
                }
            } else if is_clean_value(finding.location, value, setup, active_recognitions) {
                proof.other_values += 1;
                if left.map(String::as_str) != Some(value.as_str()) {
                    proof.other_values_changed += 1;
                }
            }
        }

        if owned_model
            .as_ref()
            .is_some_and(|m| m.is_out_of_time() || !m.is_available())
        {
            break;
        }
    }

    let model_unavailable = owned_model.as_ref().is_some_and(|m| !m.is_available());
    if let Some(slot) = shared_model {
        *slot = owned_model;
    }

    if proof.values_with_data == 0 {
        return failed_outcome(
            proof,
            if model_unavailable {
                ScrubProofFailure::ModelUnavailable
            } else {
                ScrubProofFailure::NothingToProveOn
            },
        );
    }

    let overreach = if proof.other_values > 0 {
        proof.other_values_changed as f64 / proof.other_values as f64
    } else {
        0.0
    };
    ScrubProofOutcome {
        covers: proof.values_still_with_data == 0,
        overreach,
        proof,
        failure: None,
    }
}

/// Proves a log or trace scrub rule candidate on the finding's real ClickHouse records
/// (`proveScrubRule`).
#[cfg(any(test, feature = "testkit"))]
#[allow(clippy::too_many_arguments)]
pub async fn prove_scrub_rule(
    clickhouse: &ClickHouseClient,
    cache: &mut ProofRowCache,
    project_id: Uuid,
    rule: &ScrubProofRule<'_>,
    finding: &ScrubProofFinding<'_>,
    setup: &ScanSetup,
    owner_id: Option<&str>,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> ScrubProofOutcome {
    prove_scrub_rule_with_model(
        &ScrubProofRequest {
            clickhouse,
            project_id,
            rule,
            finding,
            setup,
            owner_id,
            encryption_secret,
            now,
        },
        cache,
        None,
    )
    .await
}

pub(super) async fn prove_scrub_rule_with_model(
    req: &ScrubProofRequest<'_>,
    cache: &mut ProofRowCache,
    shared_model: Option<&mut Option<ModelRereads>>,
) -> ScrubProofOutcome {
    let ScrubProofRequest {
        clickhouse,
        project_id,
        rule,
        finding,
        setup,
        owner_id,
        encryption_secret,
        now,
    } = *req;
    let keys_value = Value::Array(
        rule.attribute_keys
            .iter()
            .map(|k| Value::String(k.clone()))
            .collect(),
    );
    let fingerprint = scrub_rule_fingerprint(&ScrubRuleFingerprintInput {
        signal: rule.signal,
        pattern_type: rule.pattern_type,
        custom_regex: rule.custom_regex,
        attribute_keys: (!rule.attribute_keys.is_empty()).then_some(&keys_value),
        scrub_action: Some(rule.scrub_action),
        fields_to_scrub: Some(rule.fields_to_scrub),
        service_id: rule.service_id,
    });
    let proof = empty_proof(fingerprint, vec![place_of(finding)], now);
    let effective_owner = owner_id
        .filter(|o| !o.is_empty())
        .unwrap_or(rule.service_id);
    let Some(plan) =
        plan_occurrence_read(Some(finding.kind), Some(finding.location)).filter(is_provable_plan)
    else {
        return failed_outcome(proof, ScrubProofFailure::NotProvable);
    };
    if effective_owner.is_empty() {
        return failed_outcome(proof, ScrubProofFailure::NotProvable);
    }
    let Some(compiled) = compile_proof_rule(rule) else {
        return failed_outcome(proof, ScrubProofFailure::RuleScrubsNothing);
    };
    let target = crate::data_security::telemetry_scrub_target::scrub_target(
        Some(finding.kind),
        finding.location,
    );
    let place_key = target
        .as_ref()
        .filter(|t| t.field == ScrubbedField::Attributes)
        .and_then(|t| t.key.as_deref());
    let project_str = project_id.to_string();

    let scrub_ctx = ScrubRowContext {
        project_id: &project_str,
        owner_id: effective_owner,
        source: plan.source,
        signal: rule.signal,
        compiled: &compiled,
        place_key,
        encryption_secret,
    };

    count_at_place(
        &PlaceCountRequest {
            clickhouse,
            project_id,
            finding,
            setup,
            plan: &plan,
            owner_id: effective_owner,
            now,
        },
        cache,
        proof,
        shared_model,
        |row| scrub_row_for_proof(&scrub_ctx, row),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::content_scan::model_files::test_helpers::{
        synthetic_test_model_rereads, synthetic_test_scan_setup,
    };

    #[tokio::test]
    async fn model_rereads_judges_before_and_after_scrub_values_with_synthetic_onnx(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let setup = synthetic_test_scan_setup(None);
        let model = synthetic_test_model_rereads(60_000.0)?;
        let before = "Ticket for Maria Gonzalez at 14 Calle Mayor, order delivered".to_string();
        let after_scrubbed = "Ticket for [REDACTED] at 14 Calle Mayor, order delivered".to_string();
        let clean = "order delivered by support team".to_string();

        // Before reading, model-backed values are not yet judged.
        assert!(!is_judged(Some(&model), Some(before.as_str())));

        let model = model_rereads_read_async(
            model,
            vec![before.clone(), after_scrubbed.clone(), clean.clone()],
        )
        .await;
        assert!(is_judged(Some(&model), Some(before.as_str())));
        assert!(is_judged(Some(&model), Some(after_scrubbed.as_str())));

        let recognitions: Option<&dyn ModelRecognitions> = Some(&model);
        let matcher =
            build_occurrence_matcher_with_model("person-name", "body", &setup, recognitions);
        assert!(matcher(&before).is_some());
        assert!(matcher(&after_scrubbed).is_none());
        assert!(matcher(&clean).is_none());
        assert!(is_clean_value("body", &clean, &setup, recognitions));
        assert!(!is_clean_value("body", &before, &setup, recognitions));
        Ok(())
    }

    #[test]
    fn scrub_row_for_proof_covers_rum_sessions_logs_and_exceptions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let email_rule =
            |fields_to_scrub: ScrubFieldsTarget| -> Result<CompiledScrubRule, &'static str> {
                compile_scrub_rules(vec![ScrubRule {
                    id: "00000000-0000-4000-8000-000000000001".to_string(),
                    name: "Mask email".to_string(),
                    pattern_type: ScrubPatternType::Email,
                    custom_regex: None,
                    scrub_action: ScrubActionType::Mask,
                    fields_to_scrub,
                    service_id: None,
                    service_name: None,
                    attribute_keys: Vec::new(),
                    sort_order: 0,
                }])
                .into_iter()
                .next()
                .ok_or("compiled email rule")
            };

        let log_both_rule = email_rule(ScrubFieldsTarget::Both)?;
        let all_rule = email_rule(ScrubFieldsTarget::All)?;
        let attrs_only_rule = email_rule(ScrubFieldsTarget::Attributes)?;

        // 1. RumSessions: scrubs `readTags` while preserving numeric tag when rule keeps numbers.
        let mut rum_row = Map::new();
        rum_row.insert(
            "readTags".to_string(),
            json!([["user.email", "alice@acme.example"], ["retry.count", "42"]]),
        );
        let rum_out = scrub_row_for_proof(
            &ScrubRowContext {
                project_id: "proj-1",
                owner_id: "rum-1",
                source: TelemetrySampleSource::RumSessions,
                signal: ScrubRuleSignal::Trace,
                compiled: &log_both_rule,
                place_key: Some("retry.count"),
                encryption_secret: "proof-secret",
            },
            &rum_row,
        );
        let rum_tags = rum_out["readTags"].to_string();
        assert!(!rum_tags.contains("alice@acme.example"), "{rum_tags}");
        assert!(rum_tags.contains("\"42\""), "{rum_tags}");

        // 2. Log: scrubs both `readBody` and `readAttributes`.
        let mut log_row = Map::new();
        log_row.insert("readBody".to_string(), json!("Contact bob@acme.example"));
        log_row.insert(
            "readAttributes".to_string(),
            json!([
                ["user.email", "bob@acme.example"],
                ["http.status_code", "200"]
            ]),
        );
        let log_out = scrub_row_for_proof(
            &ScrubRowContext {
                project_id: "proj-1",
                owner_id: "svc-1",
                source: TelemetrySampleSource::Logs,
                signal: ScrubRuleSignal::Log,
                compiled: &log_both_rule,
                place_key: Some("http.status_code"),
                encryption_secret: "proof-secret",
            },
            &log_row,
        );
        assert!(
            !log_out["readBody"]
                .as_str()
                .unwrap_or("")
                .contains("bob@acme.example"),
            "{log_out:?}"
        );
        assert!(!log_out["readAttributes"]
            .to_string()
            .contains("bob@acme.example"));
        assert!(log_out["readAttributes"].to_string().contains("\"200\""));

        // 3. Exceptions: attributes-only rule leaves exception untouched; `All`/`Events` rule
        //    scrubs `readAttributes`, `readMessage`, and `readStackTrace`.
        let mut exc_row = Map::new();
        exc_row.insert(
            "readAttributes".to_string(),
            json!([["user.email", "carol@acme.example"]]),
        );
        exc_row.insert(
            "readMessage".to_string(),
            json!("Failed for carol@acme.example"),
        );
        exc_row.insert(
            "readStackTrace".to_string(),
            json!("at send(carol@acme.example)"),
        );
        let untouched = scrub_row_for_proof(
            &ScrubRowContext {
                project_id: "proj-1",
                owner_id: "svc-1",
                source: TelemetrySampleSource::Exceptions,
                signal: ScrubRuleSignal::Trace,
                compiled: &attrs_only_rule,
                place_key: None,
                encryption_secret: "proof-secret",
            },
            &exc_row,
        );
        assert_eq!(
            untouched["readMessage"],
            json!("Failed for carol@acme.example")
        );

        let scrubbed_exc = scrub_row_for_proof(
            &ScrubRowContext {
                project_id: "proj-1",
                owner_id: "svc-1",
                source: TelemetrySampleSource::Exceptions,
                signal: ScrubRuleSignal::Trace,
                compiled: &all_rule,
                place_key: None,
                encryption_secret: "proof-secret",
            },
            &exc_row,
        );
        assert!(!scrubbed_exc["readMessage"]
            .as_str()
            .unwrap_or("")
            .contains("carol@acme.example"));
        assert!(!scrubbed_exc["readStackTrace"]
            .as_str()
            .unwrap_or("")
            .contains("carol@acme.example"));
        assert!(!scrubbed_exc["readAttributes"]
            .to_string()
            .contains("carol@acme.example"));
        Ok(())
    }
}
