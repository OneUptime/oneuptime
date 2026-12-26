//! Metric scrub-rule proof, end-to-end proven-rule planning, and rule merging.

use super::evaluator::*;
use super::*;
use crate::data_security::content_scan::model_files::{
    model_rereads_read_async, server_model_rereads_for_setup,
};
use crate::data_security::content_scan::setup::ScanSetup;
use crate::data_security::telemetry::occurrences::{
    build_occurrence_matcher_with_model, plan_occurrence_read, OccurrenceRead,
};
use crate::data_security::telemetry::sample_record::read_finding_sample_records;
use crate::data_security::telemetry::scanner::{
    read_pairs, read_text, TelemetrySampleCaps, TelemetrySampleSource,
};
use crate::data_security::telemetry_scrub_target::{ScrubRuleSignal, ScrubTarget};
use crate::drop_filter_impact::{security_events_sources, Signal};
use chrono::{DateTime, Utc};
use ou_data_classifier::custom_data_type_detector::CUSTOM_DATA_TYPE_ID_PREFIX;
use ou_data_classifier::field_classifier::ModelRecognitions;
use ou_database_agent::js::{is_js_uuid, js_trim};
use ou_db_ch::ClickHouseClient;
use ou_telemetry::otlp_codec::{MetricItemV3, ScalarEntityKeys};
use ou_telemetry::pipelines::{
    compared_scrub_rule_key, MetricFilterCheckOn, MetricFilterCombinator,
    MetricFilterConditionType, MetricPipelineRule, MetricPipelineRuleService,
    MetricPipelineRuleType, MetricRuleFilter, ScrubRuleKeyMatcher,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// Computes the 16-hex-digit fingerprint of a metric Redact Attribute rule
/// (`getMetricScrubRuleFingerprint`).
pub fn metric_scrub_rule_fingerprint(
    service_id: &str,
    attribute_key: &str,
    filters: &[Value],
    filter_condition: &str,
    redact_replacement: &str,
) -> String {
    let mut filter_rows: Vec<[String; 4]> = filters
        .iter()
        .map(|f| {
            let text = |k: &str| {
                f.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            [
                text("checkOn"),
                text("attributeKey"),
                text("conditionType"),
                text("value"),
            ]
        })
        .collect();
    filter_rows.sort_by_key(|a| json!(a).to_string());
    let payload = json!([
        "metric",
        service_id.trim().to_lowercase(),
        js_trim(attribute_key),
        filter_rows,
        js_trim(filter_condition),
        redact_replacement,
    ])
    .to_string();
    hex::encode(Sha256::digest(payload.as_bytes()))[..16].to_string()
}

/// Proves a metric Redact Attribute rule on ClickHouse metric points (`proveMetricScrubRule`).
#[allow(clippy::too_many_arguments)]
pub async fn prove_metric_scrub_rule(
    clickhouse: &ClickHouseClient,
    cache: &mut ProofRowCache,
    project_id: Uuid,
    service_id: &str,
    attribute_key: &str,
    filters: &[MetricRuleFilter],
    filter_condition: MetricFilterCombinator,
    redact_replacement: &str,
    finding: &ScrubProofFinding<'_>,
    setup: &ScanSetup,
    now: DateTime<Utc>,
) -> ScrubProofOutcome {
    let filter_vals: Vec<Value> = filters
        .iter()
        .filter_map(|f| serde_json::to_value(f).ok())
        .collect();
    let cond_str = match filter_condition {
        MetricFilterCombinator::All => "All",
        MetricFilterCombinator::Any => "Any",
    };
    let fingerprint = metric_scrub_rule_fingerprint(
        service_id,
        attribute_key,
        &filter_vals,
        cond_str,
        redact_replacement,
    );
    let proof = empty_proof(fingerprint, vec![place_of(finding)], now);
    let Some(plan) = plan_occurrence_read(Some(finding.kind), Some(finding.location)).filter(|p| {
        p.source == TelemetrySampleSource::Metrics && matches!(p.read, OccurrenceRead::Pairs { .. })
    }) else {
        return failed_outcome(proof, ScrubProofFailure::NotProvable);
    };
    if attribute_key.is_empty() || !is_js_uuid(service_id) {
        return failed_outcome(proof, ScrubProofFailure::RuleScrubsNothing);
    }
    let rule = MetricPipelineRule {
        id: "00000000-0000-4000-8000-000000000000".to_string(),
        service_id: Some(service_id.to_string()),
        rule_type: MetricPipelineRuleType::RedactAttribute,
        filter_condition,
        filters: filters.to_vec(),
        rename_from_key: None,
        rename_to_key: None,
        add_attribute_key: Some(attribute_key.to_string()),
        add_attribute_value: None,
        redact_replacement: Some(redact_replacement.to_string()),
        sample_percentage: None,
        sort_order: 0,
    };
    let project_str = project_id.to_string();

    count_at_place(
        &PlaceCountRequest {
            clickhouse,
            project_id,
            finding,
            setup,
            plan: &plan,
            owner_id: service_id,
            now,
        },
        cache,
        proof,
        None,
        |row| {
            let attributes: BTreeMap<String, String> =
                read_pairs(row.get("readAttributes")).into_iter().collect();
            let metric_row = MetricItemV3 {
                id: String::new(),
                created_at: String::new(),
                project_id: project_str.clone(),
                primary_entity_id: service_id.to_string(),
                primary_entity_type: None,
                name: read_text(row.get("readMetricName")),
                aggregation_temporality: None,
                metric_point_type: None,
                time: String::new(),
                start_time: None,
                time_unix_nano: 0,
                start_time_unix_nano: None,
                attribute_keys: attributes.keys().cloned().collect(),
                attributes,
                monitor_step_id: String::new(),
                entity_keys: Vec::new(),
                scalar_entity_keys: ScalarEntityKeys::default(),
                is_monotonic: None,
                count: None,
                sum: None,
                value: None,
                min: None,
                max: None,
                bucket_counts: Vec::new(),
                explicit_bounds: Vec::new(),
                scale: None,
                zero_count: None,
                positive_offset: None,
                positive_bucket_counts: Vec::new(),
                negative_offset: None,
                negative_bucket_counts: Vec::new(),
                summary_quantiles: Vec::new(),
                summary_values: Vec::new(),
                trace_id: None,
                span_id: None,
                retention_date: String::new(),
            };
            let left = MetricPipelineRuleService::apply_rules(
                metric_row,
                std::slice::from_ref(&rule),
                || 0.0,
            );
            let mut out = row.clone();
            let left_attrs = left.map(|m| m.attributes).unwrap_or_default();
            out.insert("readAttributes".to_string(), pairs_to_json(&left_attrs));
            out
        },
    )
    .await
}

/// Reads custom data type pattern metadata from Postgres (`readProjectDataTypePattern`).
pub async fn read_project_data_type_pattern(
    pool: &PgPool,
    project_id: Uuid,
    data_type_id: &str,
) -> Option<ProjectDataTypePattern> {
    let row_id = data_type_id.strip_prefix(CUSTOM_DATA_TYPE_ID_PREFIX)?;
    let uuid = Uuid::parse_str(row_id).ok()?;
    match sqlx::query(
        r#"SELECT "category", "pattern", "ignoreCase"
           FROM "DataSecurityCustomDataType"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(uuid)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => Some(ProjectDataTypePattern {
            category: row.try_get("category").ok().flatten(),
            pattern: row.try_get("pattern").ok().flatten(),
            ignore_case: row
                .try_get::<Option<bool>, _>("ignoreCase")
                .ok()
                .flatten()
                .unwrap_or(false),
        }),
        Ok(None) => None,
        Err(error) => {
            tracing::warn!(%project_id, data_type_id, %error, "DataSecurity: could not read custom data type pattern");
            None
        }
    }
}

/// Reads raw values at a finding's place split into `(holding, others)` for shaping
/// (`readScrubPlaceValues`, never leaves the server).
pub async fn read_scrub_place_values(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    finding: &ScrubProofFinding<'_>,
    owner_id: &str,
    setup: &ScanSetup,
    now: DateTime<Utc>,
) -> Option<(Vec<String>, Vec<String>)> {
    let mut model = server_model_rereads_for_setup(finding.is_found_by_model, setup).await;
    if model.as_ref().is_some_and(|m| !m.is_available()) {
        return None;
    }
    let plan = plan_occurrence_read(Some(finding.kind), Some(finding.location))?;
    let caps =
        TelemetrySampleCaps::for_source(plan.source, Some(setup.limits.max_bytes_per_object));
    let mut cache = ProofRowCache::default();
    let loaded = load_proof_rows(
        &ProofRowLoadRequest {
            clickhouse,
            project_id,
            plan: &plan,
            owner_id,
            finding,
            caps,
            now,
        },
        &mut cache,
    )
    .await?;
    let mut all_values = Vec::new();
    for row in &loaded.rows {
        all_values.extend(values_at(row, plan.source, caps, finding.location));
    }
    if let Some(m) = model.take() {
        model = Some(model_rereads_read_async(m, all_values.clone()).await);
    }
    let holds_the_data = build_occurrence_matcher_with_model(
        finding.data_type_id,
        finding.location,
        setup,
        model.as_ref().map(|m| m as &dyn ModelRecognitions),
    );
    let mut holding = Vec::new();
    let mut others = Vec::new();
    for value in all_values {
        if !is_judged(model.as_ref(), Some(value.as_str())) {
            continue;
        }
        if holds_the_data(&value).is_some() {
            holding.push(value);
        } else {
            others.push(value);
        }
    }
    if holding.is_empty() && others.is_empty() {
        return None;
    }
    Some((holding, others))
}

/// Loads a finding's kept records and metadata for scrub rule planning (`readScrubPlanFindingRecord`).
pub async fn read_scrub_plan_finding_record(
    pool: &PgPool,
    project_id: Uuid,
    finding_id: Uuid,
    kind: &str,
    target: ScrubTarget,
) -> Option<ScrubPlanFindingRecord> {
    let row = sqlx::query(
        r#"SELECT "_id", "dataTypeId", "dataCategory", "location", "sampleRecords",
                  "lastSeenAt", "isFoundByModel", "isFoundByContext",
                  "aiScrubRuleInputHash", "aiScrubRules"
           FROM "DataStoreFinding"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(finding_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()??;

    let data_type_id: String = row.try_get::<Option<String>, _>("dataTypeId").ok()??;
    let location: String = row.try_get::<Option<String>, _>("location").ok()??;
    if data_type_id.is_empty() || location.is_empty() {
        return None;
    }
    let sample_val: Option<Value> = row.try_get("sampleRecords").ok().flatten();
    let project_type = read_project_data_type_pattern(pool, project_id, &data_type_id).await;

    Some(ScrubPlanFindingRecord {
        finding_id: finding_id.to_string(),
        kind: kind.to_string(),
        data_type_id,
        data_category: row.try_get("dataCategory").ok().flatten(),
        location,
        target,
        sample_records: read_finding_sample_records(sample_val.as_ref()),
        last_seen_at: row.try_get("lastSeenAt").ok().flatten(),
        project_type,
        is_found_by_model: row
            .try_get::<Option<bool>, _>("isFoundByModel")
            .ok()
            .flatten()
            .unwrap_or(false),
        is_found_by_context: row.try_get("isFoundByContext").ok().flatten(),
        ai_scrub_rule_input_hash: row.try_get("aiScrubRuleInputHash").ok().flatten(),
        ai_scrub_rules: row.try_get("aiScrubRules").ok().flatten(),
    })
}

/// Proves each planned candidate in turn on real ClickHouse records and selects the narrowest
/// passing rule (`planProvenScrubRule`).
#[allow(clippy::too_many_arguments)]
pub async fn plan_proven_scrub_rule(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding: &ScrubPlanFindingRecord,
    service_id: &str,
    owner_id: Option<&str>,
    setup: &ScanSetup,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> ScrubRulePlanOfFinding {
    plan_proven_scrub_rule_with_candidates(
        pool,
        clickhouse,
        project_id,
        finding,
        service_id,
        owner_id,
        None,
        setup,
        encryption_secret,
        now,
    )
    .await
}

/// Proves explicit `only_candidates` (or planned candidates when `None`) on real ClickHouse records.
#[allow(clippy::too_many_arguments)]
pub async fn plan_proven_scrub_rule_with_candidates(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding: &ScrubPlanFindingRecord,
    service_id: &str,
    owner_id: Option<&str>,
    only_candidates: Option<Vec<ScrubRuleCandidate>>,
    setup: &ScanSetup,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> ScrubRulePlanOfFinding {
    let plan_finding = ScrubPlanFinding {
        data_type_id: &finding.data_type_id,
        data_category: finding.data_category.as_deref(),
        location: &finding.location,
        target: &finding.target,
        project_type: finding.project_type.as_ref(),
    };
    let candidates = match only_candidates {
        Some(candidates) => candidates,
        None => {
            let se_signal = match finding.target.signal {
                ScrubRuleSignal::Log => Signal::Log,
                _ => Signal::Trace,
            };
            let se_sources = if finding.data_type_id == "ip-address" {
                security_events_sources(pool, project_id, se_signal)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            plan_scrub_rule_candidates(
                &plan_finding,
                &se_sources,
                (!service_id.is_empty()).then_some(service_id),
            )
        }
    };
    let Some(ch) = clickhouse else {
        // Without ClickHouse, nothing can be proven: let the caller fall back to unproven choice.
        return ScrubRulePlanOfFinding {
            chosen: None,
            is_proven: false,
            tried: Vec::new(),
        };
    };

    let mut tried = Vec::new();
    let mut cannot_prove = true;
    let mut cache = ProofRowCache::default();
    let mut shared_model = server_model_rereads_for_setup(finding.is_found_by_model, setup).await;
    let proof_finding = ScrubProofFinding {
        finding_id: Some(&finding.finding_id),
        kind: &finding.kind,
        data_type_id: &finding.data_type_id,
        location: &finding.location,
        sample_records: &finding.sample_records,
        last_seen_at: finding.last_seen_at,
        is_found_by_model: finding.is_found_by_model,
    };

    for candidate in candidates {
        let rule = ScrubProofRule {
            signal: candidate.signal,
            pattern_type: &candidate.pattern_type,
            custom_regex: candidate.custom_regex.as_deref(),
            attribute_keys: &candidate.attribute_keys,
            scrub_action: &candidate.scrub_action,
            fields_to_scrub: &candidate.fields_to_scrub,
            service_id,
        };
        let outcome = prove_scrub_rule_with_model(
            &ScrubProofRequest {
                clickhouse: ch,
                project_id,
                rule: &rule,
                finding: &proof_finding,
                setup,
                owner_id,
                encryption_secret,
                now,
            },
            &mut cache,
            Some(&mut shared_model),
        )
        .await;
        let overreach = get_scrub_overreach(outcome.overreach);
        let unprovable = outcome
            .failure
            .is_some_and(ScrubProofFailure::is_unprovable);
        if !unprovable {
            cannot_prove = false;
        }
        let covers = outcome.covers;
        let proven = ProvenScrubCandidate {
            candidate,
            outcome,
            overreach,
        };
        let accepted = covers
            && (proven.overreach != ScrubOverreach::TooMuch
                || proven.candidate.source == ScrubRuleSource::NamedKeys);
        tried.push(proven);
        if accepted {
            let chosen = tried.last().cloned();
            return ScrubRulePlanOfFinding {
                chosen,
                is_proven: true,
                tried,
            };
        }
    }

    if cannot_prove && !tried.is_empty() {
        let all_candidates: Vec<ScrubRuleCandidate> =
            tried.iter().map(|t| t.candidate.clone()).collect();
        let unproven = pick_unproven_scrub_rule_candidate(&all_candidates, &plan_finding);
        let chosen = unproven
            .and_then(|u| tried.iter().find(|t| t.candidate == u).cloned())
            .or_else(|| tried.first().cloned());
        return ScrubRulePlanOfFinding {
            chosen,
            is_proven: false,
            tried,
        };
    }

    ScrubRulePlanOfFinding {
        chosen: None,
        is_proven: false,
        tried,
    }
}

/// Combines proofs of multiple places into a single rule proof (`combineScrubRuleProofs`).
pub fn combine_scrub_rule_proofs(
    proofs: &[StoredScrubRuleProof],
    fingerprint: String,
    now: DateTime<Utc>,
) -> StoredScrubRuleProof {
    let mut combined = empty_proof(fingerprint, Vec::new(), now);
    for proof in proofs {
        combined.places.extend(proof.places.iter().cloned());
        combined.finding_records_read += proof.finding_records_read;
        combined.records_read += proof.records_read;
        combined.values_with_data += proof.values_with_data;
        combined.values_still_with_data += proof.values_still_with_data;
        combined.other_values += proof.other_values;
        combined.other_values_changed += proof.other_values_changed;
    }
    combined
}

/// Whether two planned scrub rules can be merged into one (`canMergeScrubRules`).
pub fn can_merge_scrub_rules(
    a: &ScrubRuleCandidate,
    b: &ScrubRuleCandidate,
    a_svc: Option<&str>,
    b_svc: Option<&str>,
) -> bool {
    if a.signal != b.signal
        || a.pattern_type != b.pattern_type
        || a.custom_regex.as_deref().unwrap_or("") != b.custom_regex.as_deref().unwrap_or("")
        || a.scrub_action != b.scrub_action
        || a.fields_to_scrub != b.fields_to_scrub
        || a_svc.unwrap_or("").to_lowercase() != b_svc.unwrap_or("").to_lowercase()
    {
        return false;
    }
    if a.attribute_keys.is_empty() || b.attribute_keys.is_empty() {
        return a.attribute_keys.is_empty() && b.attribute_keys.is_empty();
    }
    !do_keys_overlap(&a.attribute_keys, &b.attribute_keys)
}

pub(super) fn do_keys_overlap(a: &[String], b: &[String]) -> bool {
    let matcher_a = ScrubRuleKeyMatcher::new(a);
    let matcher_b = ScrubRuleKeyMatcher::new(b);
    for key in a {
        let compared_a = compared_scrub_rule_key(key);
        for other in b {
            let compared_b = compared_scrub_rule_key(other);
            if compared_a == compared_b {
                continue;
            }
            if matcher_a.matches(other) || matcher_b.matches(key) {
                return true;
            }
        }
    }
    false
}

/// Deduplicates and merges two attribute-key lists (`mergeScrubRuleKeys`).
pub fn merge_scrub_rule_keys(a: &[String], b: &[String]) -> Vec<String> {
    let mut merged = Vec::new();
    let mut seen = HashSet::new();
    for key in a.iter().chain(b.iter()) {
        let compared = compared_scrub_rule_key(key);
        if compared.is_empty() || !seen.insert(compared) {
            continue;
        }
        merged.push(key.clone());
    }
    merged
}

/// Helper converting our `MetricFilter` metadata into `ou_telemetry::pipelines::MetricRuleFilter`.
pub fn to_pipeline_metric_filter(
    check_on: &str,
    attribute_key: Option<&str>,
    condition_type: &str,
    value: Option<&str>,
) -> Option<MetricRuleFilter> {
    let check_on = match check_on {
        "Metric Name" => MetricFilterCheckOn::MetricName,
        "Attribute" => MetricFilterCheckOn::Attribute,
        _ => return None,
    };
    let condition_type = match condition_type {
        "Matches Pattern Type" => MetricFilterConditionType::MatchesPatternType,
        "Matches Regex" => MetricFilterConditionType::MatchesRegex,
        "Equals" => MetricFilterConditionType::Equals,
        "Not Equals" => MetricFilterConditionType::NotEquals,
        "Contains" => MetricFilterConditionType::Contains,
        "Not Contains" => MetricFilterConditionType::NotContains,
        "Starts With" => MetricFilterConditionType::StartsWith,
        "Ends With" => MetricFilterConditionType::EndsWith,
        "Does Not Match Regex" => MetricFilterConditionType::DoesNotMatchRegex,
        "Is Present" => MetricFilterConditionType::IsPresent,
        "Is Not Present" => MetricFilterConditionType::IsNotPresent,
        "Is Empty" => MetricFilterConditionType::IsEmpty,
        "Is Not Empty" => MetricFilterConditionType::IsNotEmpty,
        _ => return None,
    };
    Some(MetricRuleFilter {
        check_on,
        attribute_key: attribute_key.filter(|k| !k.is_empty()).map(str::to_string),
        condition_type,
        value: value.map(str::to_string),
    })
}
