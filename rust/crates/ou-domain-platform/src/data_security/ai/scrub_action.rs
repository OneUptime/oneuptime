//! `ScrubTelemetry` AI action: plans proven scrub rules for a telemetry issue (with AI rule
//! writing fallback and finding-level caching), applies them atomically with rollback, says what
//! a store's owners are told of autonomous changes, and undoes them cleanly (Node's
//! `Server/Utils/AI/DataSecurity/Actions/ScrubTelemetryAction.ts` at `9d77202ce4e`).

use super::call::ForRules;
use super::containment_notice::{Containment, ContainmentNoticeContent};
use super::input::DataTypeNamer;
use super::plan::WorkRules;
use super::proposals::{PlanOutcome, PlannedChange};
use super::scrub_plan::{
    describe_scrub_plan_rule, join_rule_lines, place_key, read_scrub_plan, read_scrub_result,
    scrub_lane, scrub_plan_key, scrub_rotate_lines, scrub_wait_reasons, signal_str, ScrubLane,
    ScrubPlace, ScrubPlan, ScrubPlanRule, ScrubRuleUsed, MAX_SCRUB_PLACES_PER_PROPOSAL,
    READER_KINDS, SCRUB_PLAN_VERSION,
};
use super::scrub_writer::{
    read_kept_scrub_rule_writer_rules, scrub_rule_writer_input_hash,
    to_kept_scrub_rule_writer_rules, to_scrub_rule_candidate, write_scrub_rules,
    ScrubRuleWriterOutcome, ScrubRuleWriterPlace, ScrubRuleWriterRule,
    MAX_SCRUB_RULE_WRITER_PLACES,
};
use crate::caller_guard::holds_any_of;
use crate::data_security::checks::{
    check_of as check_info, is_telemetry_finding_check, telemetry_check_of_data_type,
    CheckedFinding, FINDING_FRESHNESS_IN_DAYS,
};
use crate::data_security::content_scan::setup::scan_setup;
use crate::data_security::feed::ISSUE_FEED;
use crate::data_security::jobs::queue_evaluation;
use crate::data_security::kinds::{kind, TELEMETRY_KINDS};
use crate::data_security::telemetry::metric_drop::find_metric_scrub_rule_readers;
use crate::data_security::telemetry::scrub_it::{
    build_metric_scrub_rule, describe_scrub_it_rule, name_scrub_it_rule, plan_proven_scrub_it_rule,
    plan_proven_scrub_it_rule_with_candidates, read_finding_service_id, read_scrubbable_target,
    save_metric_scrub_rule, save_proven_scrub_it_rule, PlannedMetricScrubRule, ProvenScrubItRule,
    ScrubRuleOrigin, ScrubRuleScope, TelemetryFindingRow, SCRUB_SERVICE_GONE,
};
use crate::data_security::telemetry::scrub_proof::{
    attribute_key_of_target, can_merge_scrub_rules, combine_scrub_rule_proofs,
    describe_scrub_rule_proof, merge_scrub_rule_keys, prove_metric_scrub_rule,
    read_scrub_plan_finding_record, scrub_finding_category, to_pipeline_metric_filter,
    ProofRowCache, ScrubPlanFinding, ScrubProofFinding, ScrubRuleCandidate, ScrubRuleSource,
    StoredScrubRuleProof,
};
use crate::data_security::telemetry::scrub_shapes::describe_scrub_place;
use crate::data_security::telemetry_scrub_coverage::{
    find_covering_scrub_rule, scrub_coverage, scrub_rule_fingerprint, ScrubRuleFingerprintInput,
    TelemetryFindingReference,
};
use crate::data_security::telemetry_scrub_target::{ScrubRuleSignal, ScrubTarget};
use crate::drop_filter_impact::Signal;
use crate::scrub_rule_readers::{find_scrub_rule_readers_with_service, ScrubRuleReading};
use chrono::{DateTime, Duration, Utc};
use ou_ai::ProjectLlm;
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_telemetry::pipelines::{MetricFilterCombinator, MetricRuleFilter};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Outcome of applying a `ScrubTelemetry` proposal (`DataSecurityAiChangeMade`).
#[derive(Debug, Clone)]
pub struct ScrubChangeMade {
    pub result: Value,
    pub summary_markdown: String,
    pub details_markdown: Option<String>,
}

/// Context of an issue & store for `ScrubTelemetryAction::plan`.
#[derive(Debug, Clone)]
pub struct ScrubIssueContext<'a> {
    pub project_id: Uuid,
    pub issue_id: Uuid,
    pub check_id: &'a str,
    pub issue_title: Option<&'a str>,
    pub data_store_id: Uuid,
    pub store_name: &'a str,
    pub store_kind: &'a str,
    pub store_service_id: Option<Uuid>,
    pub store_key: Option<&'a str>,
    pub namer: &'a DataTypeNamer,
    /// The AI rules that have the issue contained.
    pub rules: &'a WorkRules,
    pub now: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct CountedFinding {
    id: Uuid,
    data_type_id: String,
    data_type_name: Option<String>,
    data_category: Option<String>,
    location: String,
    match_count: i32,
    last_seen_at: Option<DateTime<Utc>>,
    is_found_by_context: Option<bool>,
    is_found_by_model: bool,
}

#[derive(Debug, Clone)]
struct PlannedPlace {
    place: ScrubPlace,
    attribute_key: Option<String>,
    rule: Option<ProvenScrubItRule>,
    metric: Option<PlannedMetricScrubRule>,
    metric_proof: Option<StoredScrubRuleProof>,
    metric_readers: Option<BTreeMap<String, usize>>,
}

#[derive(Debug, Clone)]
struct MergedRule {
    rule: ScrubPlanRule,
    places: Vec<PlannedPlace>,
    candidate: Option<ScrubRuleCandidate>,
    service_id: Option<String>,
}

fn rule_permissions(
    signal: ScrubRuleSignal,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match signal {
        ScrubRuleSignal::Log => (
            "LogScrubRule",
            "log scrub rules",
            "Create Project Log Scrub Rule",
            "Delete Project Log Scrub Rule",
        ),
        ScrubRuleSignal::Trace => (
            "TraceScrubRule",
            "trace scrub rules",
            "Create Project Trace Scrub Rule",
            "Delete Project Trace Scrub Rule",
        ),
        ScrubRuleSignal::Metric => (
            "MetricPipelineRule",
            "metric pipeline rules",
            "Create Project Metric Pipeline Rule",
            "Delete Project Metric Pipeline Rule",
        ),
    }
}

fn caller_has_table_permission(
    props: &InteractionProps,
    table_name: &str,
    is_create: bool,
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let Some(table) = find_table(table_name) else {
        return false;
    };
    let perms = if is_create {
        table.create_permissions()
    } else {
        table.delete_permissions()
    };
    holds_any_of(props, perms, None, false)
}

fn sorted_signals(signals: impl Iterator<Item = ScrubRuleSignal>) -> Vec<ScrubRuleSignal> {
    let mut list: Vec<ScrubRuleSignal> = signals.collect::<HashSet<_>>().into_iter().collect();
    list.sort_by_key(|s| signal_str(*s));
    list
}

/// Checks whether `props` holds permission to approve a `ScrubTelemetry` proposal
/// (`ScrubTelemetryAction.getApproveRefusal`).
pub fn approve_refusal(props: &InteractionProps, plan: Option<&Value>) -> Option<String> {
    let parsed = read_scrub_plan(plan)?;
    let signals = match &parsed.rules {
        Some(rules) => sorted_signals(rules.iter().map(|r| r.signal)),
        None => sorted_signals(parsed.places.iter().map(|p| p.signal)),
    };
    for signal in signals {
        let (table, what, create_perm, _) = rule_permissions(signal);
        if !caller_has_table_permission(props, table, true) {
            return Some(format!(
                "Approving this makes {what}, and you do not have permission to create them. Ask a Project Owner or Project Admin, or for {create_perm}."
            ));
        }
    }
    None
}

/// Checks whether `props` holds permission to undo a `ScrubTelemetry` proposal
/// (`ScrubTelemetryAction.getUndoRefusal`).
pub fn undo_refusal(props: &InteractionProps, result: Option<&Value>) -> Option<String> {
    let made: Vec<ScrubRuleUsed> = read_scrub_result(result)
        .into_iter()
        .filter(|r| r.created)
        .collect();
    let signals = sorted_signals(made.iter().filter_map(ScrubRuleUsed::signal_enum));
    for signal in signals {
        let (table, what, _, delete_perm) = rule_permissions(signal);
        if !caller_has_table_permission(props, table, false) {
            return Some(format!(
                "Undoing this deletes {what}, and you do not have permission to delete them. Ask a Project Owner or Project Admin, or for {delete_perm}."
            ));
        }
    }
    None
}

fn places_phrase(count: usize) -> String {
    if count == 1 {
        "1 place".to_string()
    } else {
        format!("{count} places")
    }
}

fn is_secret_category(category: &str) -> bool {
    category == "Secrets and credentials"
}

fn source_str(source: ScrubRuleSource) -> &'static str {
    match source {
        ScrubRuleSource::TypePattern => "TypePattern",
        ScrubRuleSource::ProjectTypePattern => "ProjectTypePattern",
        ScrubRuleSource::ContextPattern => "ContextPattern",
        ScrubRuleSource::NamedKeys => "NamedKeys",
        ScrubRuleSource::SensitiveKeys => "SensitiveKeys",
        ScrubRuleSource::OneUptimeAi => "OneUptimeAi",
    }
}

fn type_names_of(namer: &DataTypeNamer, places: &[ScrubPlace]) -> Vec<String> {
    let mut names = Vec::new();
    for place in places {
        let name = namer.name_of(&place.data_type_id, place.data_type_name.as_deref());
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

async fn read_counted_telemetry_findings(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    check_id: &str,
    now: DateTime<Utc>,
) -> Result<Vec<CountedFinding>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "dataTypeId", "dataTypeName", "dataCategory", "location",
                  "confidence", "matchCount", "isConfirmed", "isAiSuggested", "isScrubbed",
                  "lastSeenAt", "isFoundByContext", "isFoundByModel"
           FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "isSuppressed" = false
             AND "isScrubbed" = false AND "lastSeenAt" >= $3 AND "deletedAt" IS NULL
           ORDER BY "matchCount" DESC, "_id" ASC
           LIMIT 200"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .bind(now - Duration::days(FINDING_FRESHNESS_IN_DAYS))
    .fetch_all(pool)
    .await?;

    let mut out = Vec::new();
    for row in rows {
        let data_type_id: Option<String> = row.try_get("dataTypeId")?;
        let location: Option<String> = row.try_get("location")?;
        let (Some(data_type_id), Some(location)) = (data_type_id, location) else {
            continue;
        };
        if data_type_id.is_empty() || location.is_empty() {
            continue;
        }
        let confidence: Option<String> = row.try_get("confidence")?;
        let match_count: i32 = row.try_get("matchCount")?;
        let counted = CheckedFinding {
            confidence: confidence.as_deref(),
            match_count: i64::from(match_count),
            is_confirmed: row.try_get("isConfirmed")?,
            is_ai_suggested: row.try_get("isAiSuggested")?,
            is_scrubbed: row.try_get("isScrubbed")?,
            is_fixed: false,
        };
        if !counted.is_unscrubbed_telemetry()
            || telemetry_check_of_data_type(&data_type_id) != check_id
        {
            continue;
        }
        out.push(CountedFinding {
            id: row.try_get("_id")?,
            data_type_id,
            data_type_name: row.try_get("dataTypeName")?,
            data_category: row.try_get("dataCategory")?,
            location,
            match_count,
            last_seen_at: row.try_get("lastSeenAt")?,
            is_found_by_context: row.try_get("isFoundByContext")?,
            is_found_by_model: row
                .try_get::<Option<bool>, _>("isFoundByModel")?
                .unwrap_or(false),
        });
    }
    Ok(out)
}

/// Places of `issue_id` that a person previously dismissed, undid, or applied and removed
/// (`readTakenBackPlaces`).
async fn read_taken_back_places(
    pool: &PgPool,
    project_id: Uuid,
    issue_id: Uuid,
) -> Result<HashSet<String>, sqlx::Error> {
    let plans: Vec<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "plan" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "dataSecurityIssueId" = $2
             AND "kind" = 'ScrubTelemetry'
             AND "status" IN ('Applied', 'AppliedWithoutAsking', 'Undone', 'Dismissed')
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 100"#,
    )
    .bind(project_id)
    .bind(issue_id)
    .fetch_all(pool)
    .await?;

    let mut keys = HashSet::new();
    for plan in plans {
        if let Some(plan) = read_scrub_plan(plan.as_ref()) {
            for place in plan.places {
                keys.insert(place_key(&place.data_type_id, &place.location));
            }
        }
    }
    Ok(keys)
}

/// Counts readers returned by [`find_scrub_rule_readers_with_service`] (`countReaders`).
/// Returns `None` if any reader kind or Security Events was not checked.
fn parse_reader_counts(val: &Value) -> Option<(BTreeMap<String, usize>, bool)> {
    let kinds = val.get("kinds")?.as_object()?;
    let se = val.get("securityEvents")?.as_object()?;
    if se.get("isChecked") != Some(&Value::Bool(true)) {
        return None;
    }
    let mut counts = BTreeMap::new();
    for kind_name in READER_KINDS {
        let entry = kinds.get(kind_name)?.as_object()?;
        if entry.get("isChecked") != Some(&Value::Bool(true)) {
            return None;
        }
        let shown = entry
            .get("readers")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let hidden = entry
            .get("hiddenCount")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0);
        counts.insert(kind_name.to_string(), shown + hidden);
    }
    let se_loses = se
        .get("loses")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    Some((counts, se_loses))
}

fn to_candidate(rule: &ProvenScrubItRule) -> ScrubRuleCandidate {
    ScrubRuleCandidate {
        source: rule.source,
        signal: rule.signal,
        pattern_type: rule.pattern_type.clone(),
        custom_regex: rule.custom_regex.clone(),
        attribute_keys: rule.attribute_keys.clone(),
        scrub_action: rule.scrub_action.clone(),
        fields_to_scrub: rule.fields_to_scrub.clone(),
        hashes_for_security_events: rule.hashes_for_security_events,
    }
}

fn merge_planned_places(
    ctx: &ScrubIssueContext<'_>,
    planned: Vec<PlannedPlace>,
) -> Vec<MergedRule> {
    let mut merged: Vec<MergedRule> = Vec::new();

    for item in planned {
        if let Some(metric) = &item.metric {
            merged.push(MergedRule {
                rule: ScrubPlanRule {
                    signal: ScrubRuleSignal::Metric,
                    name: metric.name.clone(),
                    description: metric.description.clone(),
                    finding_ids: vec![item.place.finding_id.clone()],
                    pattern_type: None,
                    custom_regex: None,
                    attribute_keys: Vec::new(),
                    scrub_action: None,
                    fields_to_scrub: None,
                    source: None,
                    proof: item.metric_proof.clone(),
                    readers: None,
                    security_events_loses: false,
                    wait_reasons: Vec::new(),
                },
                places: vec![item],
                candidate: None,
                service_id: None,
            });
            continue;
        }

        let Some(rule) = &item.rule else {
            continue;
        };
        let candidate = to_candidate(rule);
        let svc_id = rule
            .scope
            .service_id
            .map(|id| id.to_string().to_lowercase());

        if let Some(into) = merged.iter_mut().find(|m| {
            m.candidate.as_ref().is_some_and(|c| {
                can_merge_scrub_rules(c, &candidate, m.service_id.as_deref(), svc_id.as_deref())
            })
        }) {
            into.rule.finding_ids.push(item.place.finding_id.clone());
            into.places.push(item);
            if let Some(c) = into.candidate.as_mut() {
                if !c.attribute_keys.is_empty() {
                    c.attribute_keys =
                        merge_scrub_rule_keys(&c.attribute_keys, &candidate.attribute_keys);
                }
            }
            continue;
        }

        merged.push(MergedRule {
            rule: ScrubPlanRule {
                signal: rule.signal,
                name: rule.name.clone(),
                description: rule.description.clone(),
                finding_ids: vec![item.place.finding_id.clone()],
                pattern_type: None,
                custom_regex: None,
                attribute_keys: Vec::new(),
                scrub_action: None,
                fields_to_scrub: None,
                source: None,
                proof: None,
                readers: None,
                security_events_loses: false,
                wait_reasons: Vec::new(),
            },
            places: vec![item],
            candidate: Some(candidate),
            service_id: svc_id,
        });
    }

    for entry in &mut merged {
        let Some(candidate) = entry.candidate.as_ref() else {
            continue;
        };
        let Some(first) = entry.places.first().and_then(|p| p.rule.as_ref()) else {
            continue;
        };
        let places: Vec<ScrubPlace> = entry.places.iter().map(|p| p.place.clone()).collect();
        let data_type_name = type_names_of(ctx.namer, &places).join(", ");
        if entry.places.len() > 1 {
            entry.rule.name = name_scrub_it_rule(candidate, &data_type_name, &first.scope);
            let locations: Vec<&str> = places.iter().map(|p| p.location.as_str()).collect();
            entry.rule.description = describe_scrub_it_rule(
                candidate,
                &data_type_name,
                &locations.join(", "),
                ctx.store_kind,
                &first.scope,
                ScrubRuleOrigin::OneUptimeAi,
            );
        }
        entry.rule.pattern_type = Some(candidate.pattern_type.clone());
        entry.rule.scrub_action = Some(candidate.scrub_action.clone());
        entry.rule.fields_to_scrub = Some(candidate.fields_to_scrub.clone());
        entry.rule.source = Some(source_str(first.source).to_string());
        entry.rule.custom_regex = candidate.custom_regex.clone();
        entry.rule.attribute_keys = candidate.attribute_keys.clone();

        entry.rule.proof = if entry.places.len() == 1 {
            first.proof.clone()
        } else {
            let proofs: Vec<StoredScrubRuleProof> = entry
                .places
                .iter()
                .filter_map(|p| p.rule.as_ref().and_then(|r| r.proof.clone()))
                .collect();
            if proofs.len() == entry.places.len() {
                let keys_json = json!(candidate.attribute_keys);
                let fp = scrub_rule_fingerprint(&ScrubRuleFingerprintInput {
                    signal: candidate.signal,
                    pattern_type: &candidate.pattern_type,
                    custom_regex: candidate.custom_regex.as_deref(),
                    attribute_keys: Some(&keys_json),
                    scrub_action: Some(&candidate.scrub_action),
                    fields_to_scrub: Some(&candidate.fields_to_scrub),
                    service_id: entry.service_id.as_deref().unwrap_or(""),
                });
                Some(combine_scrub_rule_proofs(&proofs, fp, ctx.now))
            } else {
                None
            }
        };
    }

    merged
}

async fn keep_scrub_rule_writer_answer(
    pool: &PgPool,
    project_id: Uuid,
    finding_id: &str,
    input_hash: &str,
    rules: &[ScrubRuleWriterRule],
) {
    let Ok(fid) = Uuid::parse_str(finding_id) else {
        return;
    };
    let kept = to_kept_scrub_rule_writer_rules(rules);
    if let Err(error) = sqlx::query(
        r#"UPDATE "DataStoreFinding"
           SET "aiScrubRuleInputHash" = $1, "aiScrubRules" = $2
           WHERE "_id" = $3 AND "projectId" = $4"#,
    )
    .bind(input_hash)
    .bind(kept)
    .bind(fid)
    .bind(project_id)
    .execute(pool)
    .await
    {
        tracing::warn!(
            %project_id,
            finding_id,
            %error,
            "DataSecurity AI: could not keep written scrub rules on finding"
        );
    }
}

struct AiPlaceWork {
    place: ScrubPlace,
    target: ScrubTarget,
    finding_row: TelemetryFindingRow,
    told: ScrubRuleWriterPlace,
    input_hash: String,
    kept: Option<Vec<ScrubRuleWriterRule>>,
}

/// Asks OneUptime AI (with DB caching on `DataStoreFinding.{aiScrubRuleInputHash,aiScrubRules}`)
/// for places Scrub It could not cover, then proves each candidate on ClickHouse records
/// (`writeRulesWithOneUptimeAi`).
async fn write_rules_with_oneuptime_ai(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    ctx: &ScrubIssueContext<'_>,
    service_id: &str,
    places: Vec<(ScrubPlace, ScrubTarget, TelemetryFindingRow)>,
) -> Result<(Vec<PlannedPlace>, usize), String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Ok((Vec::new(), places.len()));
    };
    let setup = scan_setup(&deps.pool, ctx.project_id, "", ctx.now)
        .await
        .map_err(|e| e.to_string())?;

    let mut told: Vec<AiPlaceWork> = Vec::new();
    for (place, target, finding_row) in &places {
        let Ok(fid) = Uuid::parse_str(&place.finding_id) else {
            continue;
        };
        let Some(record) = read_scrub_plan_finding_record(
            &deps.pool,
            ctx.project_id,
            fid,
            ctx.store_kind,
            target.clone(),
        )
        .await
        else {
            continue;
        };
        let ref_id = format!("P{}", told.len() + 1);
        let type_name = ctx
            .namer
            .name_of(&place.data_type_id, place.data_type_name.as_deref());
        let Some(described) = describe_scrub_place(
            ch,
            ctx.project_id,
            &ref_id,
            &record,
            &type_name,
            service_id,
            &setup,
            ctx.now,
        )
        .await
        else {
            continue;
        };
        let input_hash = scrub_rule_writer_input_hash(&described);
        let kept = if record.ai_scrub_rule_input_hash.as_deref() == Some(input_hash.as_str()) {
            read_kept_scrub_rule_writer_rules(record.ai_scrub_rules.as_ref(), &described)
        } else {
            None
        };
        told.push(AiPlaceWork {
            place: place.clone(),
            target: target.clone(),
            finding_row: finding_row.clone(),
            told: described,
            input_hash,
            kept,
        });
    }

    if told.is_empty() {
        return Ok((Vec::new(), places.len()));
    }

    let mut rules_of: HashMap<String, Vec<ScrubRuleWriterRule>> = HashMap::new();
    let mut asked_indices: Vec<usize> = Vec::new();
    for (idx, item) in told.iter().enumerate() {
        if let Some(kept) = &item.kept {
            rules_of.insert(item.told.reference.clone(), kept.clone());
        } else {
            asked_indices.push(idx);
        }
    }
    asked_indices.truncate(MAX_SCRUB_RULE_WRITER_PLACES);
    if !asked_indices.is_empty() {
        let asked_places: Vec<ScrubRuleWriterPlace> = asked_indices
            .iter()
            .map(|&idx| told[idx].told.clone())
            .collect();
        let for_rules = ForRules::new(
            ctx.rules,
            &deps.service,
            &deps.pool,
            ISSUE_FEED,
            ctx.issue_id,
        );
        match write_scrub_rules(llm, ctx.project_id, &asked_places, Some(for_rules)).await {
            ScrubRuleWriterOutcome::Nothing(detail) => {
                tracing::debug!(
                    issue_id = %ctx.issue_id,
                    detail,
                    "DataSecurity AI: OneUptime AI wrote no scrub rule for issue"
                );
            }
            ScrubRuleWriterOutcome::Written(written) => {
                for &idx in &asked_indices {
                    let item = &told[idx];
                    let matching: Vec<ScrubRuleWriterRule> = written
                        .iter()
                        .filter(|r| r.reference == item.told.reference)
                        .cloned()
                        .collect();
                    rules_of.insert(item.told.reference.clone(), matching.clone());
                    keep_scrub_rule_writer_answer(
                        &deps.pool,
                        ctx.project_id,
                        &item.place.finding_id,
                        &item.input_hash,
                        &matching,
                    )
                    .await;
                }
            }
        }
    }

    let mut planned = Vec::new();
    let secret = deps.service.encryption_secret();
    for item in told {
        let Some(written) = rules_of.get(&item.told.reference) else {
            continue;
        };
        if written.is_empty() {
            continue;
        }
        let candidates: Vec<ScrubRuleCandidate> = written
            .iter()
            .map(|r| to_scrub_rule_candidate(r, &item.told, &item.target))
            .collect();
        match plan_proven_scrub_it_rule_with_candidates(
            &deps.pool,
            deps.clickhouse.as_ref(),
            ctx.project_id,
            &item.finding_row,
            &item.target,
            Some(candidates),
            ScrubRuleOrigin::OneUptimeAi,
            secret,
            ctx.now,
        )
        .await
        {
            Ok(rule) => planned.push(PlannedPlace {
                place: item.place,
                attribute_key: attribute_key_of_target(&item.target).map(str::to_string),
                rule: Some(rule),
                metric: None,
                metric_proof: None,
                metric_readers: None,
            }),
            Err(DbError::BadData(_)) => {}
            Err(error) => return Err(error.to_string()),
        }
    }

    let unscrubbable = places.len().saturating_sub(planned.len());
    Ok((planned, unscrubbable))
}

fn build_lane_change(
    ctx: &ScrubIssueContext<'_>,
    lane: ScrubLane,
    rules: &[MergedRule],
    service_id: Option<&str>,
    service_name: Option<&str>,
    unscrubbable: usize,
) -> PlannedChange {
    let places: Vec<ScrubPlace> = rules
        .iter()
        .flat_map(|r| r.places.iter().map(|p| p.place.clone()))
        .collect();
    let check_title = check_info(ctx.check_id)
        .map(|c| c.title)
        .or(ctx.issue_title)
        .unwrap_or("");
    let type_names = type_names_of(ctx.namer, &places);
    let rotate_lines = scrub_rotate_lines(&places, ctx.store_name);
    let plan = ScrubPlan {
        version: Some(SCRUB_PLAN_VERSION),
        kind: ctx.store_kind.to_string(),
        service_id: service_id.map(str::to_string),
        service_name: service_name.map(str::to_string),
        lane: Some(lane),
        places: places.clone(),
        rules: Some(rules.iter().map(|r| r.rule.clone()).collect()),
    };
    let is_made_on_its_own = lane != ScrubLane::Ask;
    let owner_word = if ctx.store_kind == kind::TELEMETRY_SESSION_REPLAYS {
        "application"
    } else {
        "service"
    };

    let title = if places.len() == 1 {
        format!(
            "Scrub {} in {} of {}",
            type_names.first().map(String::as_str).unwrap_or(""),
            places[0].location,
            ctx.store_name
        )
    } else {
        format!(
            "Scrub {} in {} of {}",
            type_names.join(", "),
            places_phrase(places.len()),
            ctx.store_name
        )
    };

    let mut change_parts: Vec<MarkdownText> = vec![if rules.len() == 1 {
        FeedMarkdown::template(&["One scrub rule, made as Scrub It makes it:"], &[])
    } else {
        let count = rules.len().to_string();
        FeedMarkdown::template(
            &["", " scrub rules, made as Scrub It makes them:"],
            &[MarkdownArg::Text(&count)],
        )
    }];
    let rule_bullets: Vec<MarkdownText> = rules
        .iter()
        .map(|r| join_rule_lines(&describe_scrub_plan_rule(&r.rule)))
        .collect();
    let rule_bullet_args: Vec<MarkdownArg<'_>> =
        rule_bullets.iter().map(MarkdownArg::Markdown).collect();
    change_parts.push(FeedMarkdown::bullet_list(&rule_bullet_args, None));
    if unscrubbable > 0 {
        let phrase = places_phrase(unscrubbable);
        change_parts.push(FeedMarkdown::template(
            &[
                "",
                " no scrub rule can reach stay as they are: only the code that writes them can stop them.",
            ],
            &[MarkdownArg::Text(&phrase)],
        ));
    }
    let change_args: Vec<MarkdownArg<'_>> =
        change_parts.iter().map(MarkdownArg::Markdown).collect();
    let change_markdown = FeedMarkdown::join(&change_args, "\n\n")
        .as_str()
        .to_string();

    let type_args: Vec<MarkdownArg<'_>> = type_names
        .iter()
        .map(|name| MarkdownArg::Text(name))
        .collect();
    let joined_types = FeedMarkdown::join(&type_args, ", ");
    let verb = if type_names.len() == 1 { "was" } else { "were" };
    let places_str = places_phrase(places.len());
    let days = FINDING_FRESHNESS_IN_DAYS.to_string();
    let mut reason_parts: Vec<MarkdownText> = vec![FeedMarkdown::template(
        &[
            "**",
            "**: ",
            " ",
            " found in ",
            " of ",
            " in the last ",
            " days, and no scrub rule hides it as the telemetry arrives. Every new record copies it again until the code stops writing it.",
        ],
        &[
            MarkdownArg::Text(check_title),
            MarkdownArg::Markdown(&joined_types),
            MarkdownArg::Text(verb),
            MarkdownArg::Text(&places_str),
            MarkdownArg::Text(ctx.store_name),
            MarkdownArg::Text(&days),
        ],
    )];
    let place_bullets: Vec<MarkdownText> = places
        .iter()
        .map(|place| {
            let loc = FeedMarkdown::code(&place.location);
            let name = ctx
                .namer
                .name_of(&place.data_type_id, place.data_type_name.as_deref());
            let count = place.match_count.unwrap_or(0).to_string();
            FeedMarkdown::template(
                &["", ": ", ", ", " matched in the last scans"],
                &[
                    MarkdownArg::Markdown(&loc),
                    MarkdownArg::Text(&name),
                    MarkdownArg::Text(&count),
                ],
            )
        })
        .collect();
    let place_bullet_args: Vec<MarkdownArg<'_>> =
        place_bullets.iter().map(MarkdownArg::Markdown).collect();
    reason_parts.push(FeedMarkdown::bullet_list(&place_bullet_args, None));
    reason_parts.extend(rotate_lines);
    let reason_args: Vec<MarkdownArg<'_>> =
        reason_parts.iter().map(MarkdownArg::Markdown).collect();
    let reason_markdown = FeedMarkdown::join(&reason_args, "\n\n")
        .as_str()
        .to_string();

    let proof_first = if is_made_on_its_own {
        FeedMarkdown::template(
            &[
                "Each rule was proven before anything was made: run through the code ingest runs on the records the data was seen in and the newest of its ",
                ", it hid the data in every value that held it, changed none of the others at its place, and nothing in the project reads what it hides.",
            ],
            &[MarkdownArg::Text(owner_word)],
        )
    } else {
        FeedMarkdown::template(
            &[
                "Each rule proven before it was offered was run through the code ingest runs on the records the data was seen in and the newest of its ",
                "; what each changed is said above.",
            ],
            &[MarkdownArg::Text(owner_word)],
        )
    };
    let proof_second = FeedMarkdown::template(
        &["The issue's own check decides. Once the rules are made, the store is checked again: the issue resolves when none of its data is left unscrubbed, and every later scan keeps checking."],
        &[],
    );
    let proof_markdown = FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(&proof_first),
            MarkdownArg::Markdown(&proof_second),
        ],
        " ",
    )
    .as_str()
    .to_string();

    let undo_markdown = "Undo deletes the scrub rules this made - never a rule that was there before - and checks the store again: from the issue's timeline, or from Data Security > AI. New telemetry is then stored as it arrives; what was hidden stays hidden.".to_string();

    PlannedChange {
        title,
        change_markdown,
        reason_markdown,
        proof_markdown,
        undo_markdown,
        plan: plan.to_json(),
        plan_key: scrub_plan_key(&places, lane),
        safety: None,
        meets_default_conditions: lane == ScrubLane::Alone,
        can_run_without_asking: Some(is_made_on_its_own),
        is_named_by_rule: false,
    }
}

async fn plan_metric_scrub_place(
    deps: &ExecutorDeps,
    ctx: &ScrubIssueContext<'_>,
    finding: &CountedFinding,
    finding_row: &TelemetryFindingRow,
    target: &ScrubTarget,
    service_id_str: Option<&str>,
    place: ScrubPlace,
) -> Result<Option<PlannedPlace>, String> {
    let type_name = ctx
        .namer
        .name_of(&finding.data_type_id, finding.data_type_name.as_deref());
    let metric_rule = match build_metric_scrub_rule(finding_row, target, &type_name) {
        Ok(rule) => rule,
        Err(DbError::BadData(_)) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };

    let mut metric_proof = None;
    let mut metric_readers = None;
    if let (Some(ch), Some(svc)) = (deps.clickhouse.as_ref(), service_id_str) {
        let setup = scan_setup(&deps.pool, ctx.project_id, "", ctx.now)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(rec) = read_scrub_plan_finding_record(
            &deps.pool,
            ctx.project_id,
            finding.id,
            ctx.store_kind,
            target.clone(),
        )
        .await
        {
            let pipeline_filters: Vec<MetricRuleFilter> = metric_rule
                .filters
                .iter()
                .filter_map(|f| {
                    to_pipeline_metric_filter(
                        f.get("checkOn").and_then(Value::as_str).unwrap_or_default(),
                        f.get("attributeKey").and_then(Value::as_str),
                        f.get("conditionType")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                        f.get("value").and_then(Value::as_str),
                    )
                })
                .collect();
            let combinator = if metric_rule.filter_condition == "Any" {
                MetricFilterCombinator::Any
            } else {
                MetricFilterCombinator::All
            };
            let mut cache = ProofRowCache::default();
            let outcome = prove_metric_scrub_rule(
                ch,
                &mut cache,
                ctx.project_id,
                &svc.to_lowercase(),
                &metric_rule.attribute_key,
                &pipeline_filters,
                combinator,
                &metric_rule.redact_replacement,
                &ScrubProofFinding {
                    finding_id: Some(&rec.finding_id),
                    kind: &rec.kind,
                    data_type_id: &rec.data_type_id,
                    location: &rec.location,
                    sample_records: &rec.sample_records,
                    last_seen_at: rec.last_seen_at,
                    is_found_by_model: rec.is_found_by_model,
                },
                &setup,
                ctx.now,
            )
            .await;
            if outcome.failure.is_none() && outcome.covers {
                metric_proof = Some(outcome.proof);
            }
        }
        metric_readers = find_metric_scrub_rule_readers(
            &deps.pool,
            Some(ch),
            &deps.service,
            ctx.project_id,
            &svc.to_lowercase(),
            &metric_rule.attribute_key,
            &InteractionProps::root(),
            ctx.now,
        )
        .await;
    }

    Ok(Some(PlannedPlace {
        place,
        attribute_key: None,
        rule: None,
        metric: Some(metric_rule),
        metric_proof,
        metric_readers,
    }))
}

async fn populate_scrub_rule_readers_and_wait_reasons(
    deps: &ExecutorDeps,
    ctx: &ScrubIssueContext<'_>,
    rules: &mut [MergedRule],
    taken_back: &HashSet<String>,
    service_id_str: Option<&str>,
) {
    let project_str = ctx.project_id.to_string();
    let root = InteractionProps::root();
    for entry in rules {
        if entry.rule.signal == ScrubRuleSignal::Metric {
            entry.rule.readers = entry.places.first().and_then(|p| p.metric_readers.clone());
        } else {
            let unique_types: HashSet<&str> = entry
                .places
                .iter()
                .map(|p| p.place.data_type_id.as_str())
                .collect();
            let single_type =
                (unique_types.len() == 1).then(|| entry.places[0].place.data_type_id.clone());
            let known_keys: Vec<String> = entry
                .places
                .iter()
                .filter_map(|p| p.attribute_key.clone())
                .collect();
            let reading = ScrubRuleReading {
                signal: if entry.rule.signal == ScrubRuleSignal::Log {
                    Signal::Log
                } else {
                    Signal::Trace
                },
                pattern_type: entry.rule.pattern_type.clone().unwrap_or_default(),
                custom_regex: entry.rule.custom_regex.clone(),
                scrub_action: entry.rule.scrub_action.clone(),
                fields_to_scrub: entry.rule.fields_to_scrub.clone(),
                service_id: entry.service_id.clone(),
                data_type_id: single_type,
                attribute_keys: entry.rule.attribute_keys.clone(),
            };
            let raw_readers = find_scrub_rule_readers_with_service(
                &deps.service,
                &deps.pool,
                &root,
                &project_str,
                reading,
                &known_keys,
            )
            .await;
            if let Some((counts, se_loses)) = parse_reader_counts(&raw_readers) {
                entry.rule.readers = Some(counts);
                entry.rule.security_events_loses = se_loses;
            }
        }
        let is_taken_back = entry
            .places
            .iter()
            .any(|p| taken_back.contains(&place_key(&p.place.data_type_id, &p.place.location)));
        let effective_svc = entry.service_id.as_deref().or(service_id_str);
        entry.rule.wait_reasons = scrub_wait_reasons(
            &entry.rule,
            effective_svc,
            is_taken_back,
            ctx.store_kind == kind::TELEMETRY_SESSION_REPLAYS,
        );
    }
}

/// Plans `ScrubTelemetry` containment proposals for a telemetry issue (`ScrubTelemetryAction.plan`).
pub async fn plan_scrub_telemetry(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    ctx: &ScrubIssueContext<'_>,
) -> Result<PlanOutcome, String> {
    if !is_telemetry_finding_check(ctx.check_id) || !TELEMETRY_KINDS.contains(&ctx.store_kind) {
        return Ok(PlanOutcome::Nothing("not-telemetry".to_string()));
    }
    let counted = read_counted_telemetry_findings(
        &deps.pool,
        ctx.project_id,
        ctx.data_store_id,
        ctx.check_id,
        ctx.now,
    )
    .await
    .map_err(|e| e.to_string())?;
    if counted.is_empty() {
        return Ok(PlanOutcome::Nothing("no-unscrubbed-finding".to_string()));
    }

    let coverage = scrub_coverage(&deps.pool, ctx.project_id)
        .await
        .map_err(|e| e.to_string())?;
    let service_id_uuid =
        read_finding_service_id(ctx.store_kind, ctx.store_service_id, ctx.store_key)
            .or(ctx.store_service_id);
    let service_id_str = service_id_uuid.map(|id| id.to_string());
    let taken_back = read_taken_back_places(&deps.pool, ctx.project_id, ctx.issue_id)
        .await
        .map_err(|e| e.to_string())?;

    let mut planned: Vec<PlannedPlace> = Vec::new();
    let mut for_ai: Vec<(ScrubPlace, ScrubTarget, TelemetryFindingRow)> = Vec::new();
    let mut unscrubbable: usize = 0;
    let mut seen: HashSet<String> = HashSet::new();
    let secret = deps.service.encryption_secret();

    for finding in counted {
        if planned.len() + for_ai.len() >= MAX_SCRUB_PLACES_PER_PROPOSAL {
            break;
        }
        let dummy_target = ScrubTarget {
            signal: ScrubRuleSignal::Log,
            field: crate::data_security::telemetry_scrub_target::ScrubbedField::Body,
            key: None,
        };
        let category = scrub_finding_category(&ScrubPlanFinding {
            data_type_id: &finding.data_type_id,
            data_category: finding.data_category.as_deref(),
            location: &finding.location,
            target: &dummy_target,
            project_type: None,
        });
        let pkey = place_key(&finding.data_type_id, &finding.location);
        if !seen.insert(pkey) {
            continue;
        }

        let covered = find_covering_scrub_rule(
            &coverage,
            &TelemetryFindingReference {
                kind: ctx.store_kind,
                data_type_id: &finding.data_type_id,
                location: &finding.location,
                service_id: service_id_str.as_deref(),
                is_found_by_context: finding.is_found_by_context,
                is_found_by_model: Some(finding.is_found_by_model),
            },
        );
        if covered.is_some() {
            continue;
        }

        let target = match read_scrubbable_target(
            ctx.store_kind,
            &finding.data_type_id,
            &finding.location,
        ) {
            Ok((_, _, target)) => target,
            Err(DbError::BadData(_)) => {
                unscrubbable += 1;
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };

        let place = ScrubPlace {
            finding_id: finding.id.to_string(),
            data_type_id: finding.data_type_id.clone(),
            data_type_name: finding.data_type_name.clone(),
            location: finding.location.clone(),
            signal: target.signal,
            is_secret: is_secret_category(category),
            last_seen_at: finding
                .last_seen_at
                .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            match_count: Some(i64::from(finding.match_count)),
            is_found_by_context: finding.is_found_by_context,
            is_found_by_model: finding.is_found_by_model,
        };

        let finding_row = TelemetryFindingRow {
            id: finding.id,
            data_store_id: ctx.data_store_id,
            data_type_id: finding.data_type_id.clone(),
            data_type_name: finding.data_type_name.clone(),
            location: finding.location.clone(),
            store_kind: ctx.store_kind.to_string(),
            service_id: ctx.store_service_id,
            store_key: ctx.store_key.map(str::to_string),
            is_found_by_context: finding.is_found_by_context,
            is_found_by_model: Some(finding.is_found_by_model),
        };

        if target.signal == ScrubRuleSignal::Metric {
            match plan_metric_scrub_place(
                deps,
                ctx,
                &finding,
                &finding_row,
                &target,
                service_id_str.as_deref(),
                place,
            )
            .await?
            {
                Some(entry) => planned.push(entry),
                None => unscrubbable += 1,
            }
            continue;
        }

        match plan_proven_scrub_it_rule(
            &deps.pool,
            deps.clickhouse.as_ref(),
            ctx.project_id,
            &finding_row,
            &target,
            ScrubRuleOrigin::OneUptimeAi,
            secret,
            ctx.now,
        )
        .await
        {
            Ok(rule) => {
                planned.push(PlannedPlace {
                    place,
                    attribute_key: attribute_key_of_target(&target).map(str::to_string),
                    rule: Some(rule),
                    metric: None,
                    metric_proof: None,
                    metric_readers: None,
                });
            }
            Err(DbError::BadData(msg)) => {
                if msg == SCRUB_SERVICE_GONE {
                    unscrubbable += 1;
                } else {
                    for_ai.push((place, target, finding_row));
                }
            }
            Err(error) => return Err(error.to_string()),
        }
    }

    if !for_ai.is_empty() {
        if let Some(svc) = service_id_str.as_deref() {
            let (ai_planned, ai_unscrubbable) =
                write_rules_with_oneuptime_ai(deps, llm, ctx, &svc.to_lowercase(), for_ai).await?;
            planned.extend(ai_planned);
            unscrubbable += ai_unscrubbable;
        } else {
            unscrubbable += for_ai.len();
        }
    }

    if planned.is_empty() {
        return Ok(PlanOutcome::Nothing(
            if unscrubbable > 0 {
                "not-scrubbable"
            } else {
                "already-scrubbed"
            }
            .to_string(),
        ));
    }

    let mut rules = merge_planned_places(ctx, planned);
    populate_scrub_rule_readers_and_wait_reasons(
        deps,
        ctx,
        &mut rules,
        &taken_back,
        service_id_str.as_deref(),
    )
    .await;

    let all_places: Vec<ScrubPlace> = rules
        .iter()
        .flat_map(|r| r.places.iter().map(|p| p.place.clone()))
        .collect();
    let mut by_lane: BTreeMap<ScrubLane, Vec<MergedRule>> = BTreeMap::new();
    for entry in rules {
        let lane = scrub_lane(&entry.rule, &all_places);
        by_lane.entry(lane).or_default().push(entry);
    }
    let service_name = by_lane
        .values()
        .flatten()
        .find_map(|r| {
            r.places
                .first()
                .and_then(|p| p.rule.as_ref())
                .map(|rule| rule.scope.service_name.as_str())
                .filter(|name| !name.is_empty())
        })
        .map(str::to_string);

    let lanes: Vec<ScrubLane> = [ScrubLane::Alone, ScrubLane::Widen, ScrubLane::Ask]
        .into_iter()
        .filter(|lane| by_lane.contains_key(lane))
        .collect();
    let last_lane = lanes.last().copied();
    let mut changes = Vec::new();
    for lane in lanes {
        if let Some(lane_rules) = by_lane.get(&lane) {
            changes.push(build_lane_change(
                ctx,
                lane,
                lane_rules,
                service_id_str.as_deref(),
                service_name.as_deref(),
                if Some(lane) == last_lane {
                    unscrubbable
                } else {
                    0
                },
            ));
        }
    }

    Ok(PlanOutcome::Planned(changes))
}

async fn is_finding_there(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    finding_id: &str,
) -> Result<bool, DbError> {
    let Ok(fid) = Uuid::parse_str(finding_id) else {
        return Ok(false);
    };
    sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
               SELECT 1 FROM "DataStoreFinding"
               WHERE "_id" = $1 AND "projectId" = $2 AND "dataStoreId" = $3 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(fid)
    .bind(project_id)
    .bind(data_store_id)
    .fetch_one(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))
}

async fn delete_scrub_rule(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    rule: &ScrubRuleUsed,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let Ok(rule_id) = Uuid::parse_str(&rule.scrub_rule_id) else {
        return Ok(());
    };
    let Some(signal) = rule.signal_enum() else {
        return Ok(());
    };
    let (table_name, _, _, _) = rule_permissions(signal);
    let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT EXISTS(SELECT 1 FROM "{table_name}" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#
    )))
    .bind(rule_id)
    .bind(project_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if !exists {
        return Ok(());
    }
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} table missing")))?;
    let mut query = serde_json::Map::new();
    query.insert("_id".to_string(), json!(rule_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    service
        .delete_by(table, DeleteBy::new(query, props.clone()))
        .await?;
    Ok(())
}

async fn mark_findings(pool: &PgPool, project_id: Uuid, plan: &ScrubPlan) {
    let Ok(coverage) = scrub_coverage(pool, project_id).await else {
        return;
    };
    for place in &plan.places {
        let Ok(fid) = Uuid::parse_str(&place.finding_id) else {
            continue;
        };
        let covered = find_covering_scrub_rule(
            &coverage,
            &TelemetryFindingReference {
                kind: &plan.kind,
                data_type_id: &place.data_type_id,
                location: &place.location,
                service_id: plan.service_id.as_deref(),
                is_found_by_context: place.is_found_by_context,
                is_found_by_model: Some(place.is_found_by_model),
            },
        )
        .is_some();
        if let Err(error) = sqlx::query(
            r#"UPDATE "DataStoreFinding" SET "isScrubbed" = $1 WHERE "_id" = $2 AND "projectId" = $3"#,
        )
        .bind(covered)
        .bind(fid)
        .bind(project_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                finding_id = %fid,
                %project_id,
                covered,
                %error,
                "ScrubAction: could not update DataStoreFinding.isScrubbed"
            );
        }
    }
}

async fn create_rule_for_legacy_or_metric_place(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    plan: &ScrubPlan,
    place: &ScrubPlace,
) -> Result<(ScrubRuleSignal, String, String), DbError> {
    let (_, _, target) = read_scrubbable_target(&plan.kind, &place.data_type_id, &place.location)?;
    let service_id = plan
        .service_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());
    let (namer, _) = super::engine::read_data_types(pool, project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let type_name = namer.name_of(&place.data_type_id, place.data_type_name.as_deref());
    let finding_id = Uuid::parse_str(&place.finding_id)
        .map_err(|_| DbError::BadData("Invalid finding ID.".to_string()))?;
    let row = TelemetryFindingRow {
        id: finding_id,
        data_store_id: Uuid::nil(),
        data_type_id: place.data_type_id.clone(),
        data_type_name: place.data_type_name.clone(),
        location: place.location.clone(),
        store_kind: plan.kind.clone(),
        service_id,
        store_key: None,
        is_found_by_context: place.is_found_by_context,
        is_found_by_model: Some(place.is_found_by_model),
    };

    if target.signal == ScrubRuleSignal::Metric {
        let metric = build_metric_scrub_rule(&row, &target, &type_name)?;
        let (id, name) = save_metric_scrub_rule(service, project_id, props, &metric).await?;
        return Ok((ScrubRuleSignal::Metric, id, name));
    }
    let planned = plan_proven_scrub_it_rule(
        pool,
        None,
        project_id,
        &row,
        &target,
        ScrubRuleOrigin::OneUptimeAi,
        service.encryption_secret(),
        Utc::now(),
    )
    .await?;
    let (id, name) = save_proven_scrub_it_rule(pool, service, project_id, props, &planned).await?;
    Ok((planned.signal, id, name))
}

async fn save_plan_rule(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    plan: &ScrubPlan,
    rule: &ScrubPlanRule,
) -> Result<(String, String), DbError> {
    let scope = ScrubRuleScope {
        service_id: plan
            .service_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok()),
        service_name: plan.service_name.clone().unwrap_or_default(),
    };
    let planned = ProvenScrubItRule {
        signal: rule.signal,
        pattern_type: rule.pattern_type.clone().unwrap_or_default(),
        custom_regex: rule.custom_regex.clone(),
        attribute_keys: rule.attribute_keys.clone(),
        scrub_action: rule.scrub_action.clone().unwrap_or_default(),
        fields_to_scrub: rule.fields_to_scrub.clone().unwrap_or_default(),
        hashes_for_security_events: false,
        data_type_id: String::new(),
        data_type_name: String::new(),
        scope,
        name: rule.name.clone(),
        description: rule.description.clone(),
        source: ScrubRuleSource::OneUptimeAi,
        proof: rule.proof.clone(),
        overreach: None,
        finding_id: Uuid::nil(),
    };
    save_proven_scrub_it_rule(pool, service, project_id, props, &planned).await
}

fn proven_lines_of(plan: &ScrubPlan) -> Vec<MarkdownText> {
    plan.rules
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter_map(|rule| {
            let proof = rule.proof.as_ref()?;
            let desc = describe_scrub_rule_proof(proof);
            Some(FeedMarkdown::template(
                &["**", "**: ", ""],
                &[MarkdownArg::Text(&rule.name), MarkdownArg::Text(&desc)],
            ))
        })
        .collect()
}

/// Applies a `ScrubTelemetry` proposal atomically with rollback on failure
/// (`ScrubTelemetryAction.apply`).
pub async fn apply_scrub_telemetry(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Option<Uuid>,
    plan_json: Option<&Value>,
    props: &InteractionProps,
) -> Result<ScrubChangeMade, DbError> {
    let plan = read_scrub_plan(plan_json)
        .filter(|p| !p.places.is_empty() && p.rules.as_ref().is_none_or(|rules| !rules.is_empty()));
    let Some(plan) = plan else {
        return Err(DbError::BadData(
            "This proposal no longer says what to scrub, so nothing was done.".to_string(),
        ));
    };
    let store_id = data_store_id.unwrap_or_else(Uuid::nil);

    let mut used: Vec<ScrubRuleUsed> = Vec::new();
    let apply_result: Result<(), DbError> = async {
        if plan.rules.is_none() {
            for place in &plan.places {
                if !is_finding_there(pool, project_id, store_id, &place.finding_id).await? {
                    continue;
                }
                let coverage = scrub_coverage(pool, project_id)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
                if let Some(existing) = find_covering_scrub_rule(
                    &coverage,
                    &TelemetryFindingReference {
                        kind: &plan.kind,
                        data_type_id: &place.data_type_id,
                        location: &place.location,
                        service_id: plan.service_id.as_deref(),
                        is_found_by_context: place.is_found_by_context,
                        is_found_by_model: Some(place.is_found_by_model),
                    },
                ) {
                    let made_here = used
                        .iter()
                        .any(|r| r.created && r.scrub_rule_id == existing.id);
                    used.push(ScrubRuleUsed {
                        finding_id: place.finding_id.clone(),
                        signal: signal_str(existing.signal).to_string(),
                        scrub_rule_id: existing.id.clone(),
                        scrub_rule_name: existing.name.clone(),
                        created: made_here,
                    });
                    continue;
                }
                let (sig, id, name) = create_rule_for_legacy_or_metric_place(
                    pool, service, project_id, props, &plan, place,
                )
                .await?;
                used.push(ScrubRuleUsed {
                    finding_id: place.finding_id.clone(),
                    signal: signal_str(sig).to_string(),
                    scrub_rule_id: id,
                    scrub_rule_name: name,
                    created: true,
                });
            }
        }

        for rule in plan.rules.as_deref().unwrap_or_default() {
            let mut places = Vec::new();
            for fid in &rule.finding_ids {
                if let Some(place) = plan.places.iter().find(|p| &p.finding_id == fid) {
                    if is_finding_there(pool, project_id, store_id, fid).await? {
                        places.push(place);
                    }
                }
            }
            if places.is_empty() {
                continue;
            }
            let coverage = scrub_coverage(pool, project_id)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            let covering: Vec<Option<_>> = places
                .iter()
                .map(|place| {
                    find_covering_scrub_rule(
                        &coverage,
                        &TelemetryFindingReference {
                            kind: &plan.kind,
                            data_type_id: &place.data_type_id,
                            location: &place.location,
                            service_id: plan.service_id.as_deref(),
                            is_found_by_context: place.is_found_by_context,
                            is_found_by_model: Some(place.is_found_by_model),
                        },
                    )
                })
                .collect();
            if covering.iter().all(Option::is_some) {
                for (place, existing) in places.into_iter().zip(covering) {
                    if let Some(existing) = existing {
                        let made_here = used
                            .iter()
                            .any(|r| r.created && r.scrub_rule_id == existing.id);
                        used.push(ScrubRuleUsed {
                            finding_id: place.finding_id.clone(),
                            signal: signal_str(existing.signal).to_string(),
                            scrub_rule_id: existing.id.clone(),
                            scrub_rule_name: existing.name.clone(),
                            created: made_here,
                        });
                    }
                }
                continue;
            }
            if rule.signal == ScrubRuleSignal::Metric {
                for place in places {
                    let (sig, id, name) = create_rule_for_legacy_or_metric_place(
                        pool, service, project_id, props, &plan, place,
                    )
                    .await?;
                    used.push(ScrubRuleUsed {
                        finding_id: place.finding_id.clone(),
                        signal: signal_str(sig).to_string(),
                        scrub_rule_id: id,
                        scrub_rule_name: name,
                        created: true,
                    });
                }
                continue;
            }
            let (id, name) = save_plan_rule(pool, service, project_id, props, &plan, rule).await?;
            for place in places {
                used.push(ScrubRuleUsed {
                    finding_id: place.finding_id.clone(),
                    signal: signal_str(rule.signal).to_string(),
                    scrub_rule_id: id.clone(),
                    scrub_rule_name: name.clone(),
                    created: true,
                });
            }
        }
        Ok(())
    }
    .await;

    if let Err(error) = apply_result {
        let mut deleted: HashSet<String> = HashSet::new();
        let root = InteractionProps::root();
        for rule in &used {
            if !rule.created || !deleted.insert(rule.scrub_rule_id.clone()) {
                continue;
            }
            if let Err(rollback_err) =
                delete_scrub_rule(service, pool, project_id, rule, &root).await
            {
                tracing::error!(
                    rule_id = %rule.scrub_rule_id,
                    error = %rollback_err,
                    "DataSecurity AI: could not roll back scrub rule after apply failure"
                );
            }
        }
        return Err(error);
    }

    mark_findings(pool, project_id, &plan).await;
    queue_evaluation(pool, project_id).await;

    let mut unique_names: Vec<String> = Vec::new();
    for rule in used.iter().filter(|r| r.created) {
        if !unique_names.contains(&rule.scrub_rule_name) {
            unique_names.push(rule.scrub_rule_name.clone());
        }
    }
    let name_md: Vec<MarkdownText> = unique_names
        .iter()
        .map(|name| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)]))
        .collect();
    let store_name: String = if let Some(sid) = data_store_id {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "name" FROM "DataStore" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(sid)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .unwrap_or_default()
    } else {
        String::new()
    };

    let mut details: Vec<MarkdownText> = proven_lines_of(&plan);
    details.extend(scrub_rotate_lines(&plan.places, &store_name));
    if !name_md.is_empty() {
        details.push(FeedMarkdown::template(
            &["Undo deletes these rules - never one that was there before: press Undo on this entry, or in Data Security > AI."],
            &[],
        ));
    }
    let details_markdown = if details.is_empty() {
        None
    } else {
        let args: Vec<MarkdownArg<'_>> = details.iter().map(MarkdownArg::Markdown).collect();
        Some(FeedMarkdown::join(&args, "\n\n").as_str().to_string())
    };
    let summary_markdown = if name_md.is_empty() {
        "Every place was already covered by a scrub rule, so no rule was made. The store is being checked again.".to_string()
    } else {
        let args: Vec<MarkdownArg<'_>> = name_md.iter().map(MarkdownArg::Markdown).collect();
        let joined = FeedMarkdown::join(&args, ", ");
        FeedMarkdown::template(
            &["Scrub rules made: ", ". The store is being checked again."],
            &[MarkdownArg::Markdown(&joined)],
        )
        .as_str()
        .to_string()
    };

    Ok(ScrubChangeMade {
        result: json!({ "rules": used }),
        summary_markdown,
        details_markdown,
    })
}

/// What a store's owners are told of a `ScrubTelemetry` proposal that OneUptime AI applied without
/// asking, or `None` when it made no rule (`ScrubTelemetryAction.onMadeWithoutAsking`).
pub async fn containment_of_scrub(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    proposal_title: &str,
    plan_json: Option<&Value>,
    made_result: Option<&Value>,
) -> Result<Option<Containment>, sqlx::Error> {
    let Some(plan) = read_scrub_plan(plan_json) else {
        return Ok(None);
    };
    let made: Vec<ScrubRuleUsed> = read_scrub_result(made_result)
        .into_iter()
        .filter(|r| r.created)
        .collect();
    if made.is_empty() {
        return Ok(None);
    }
    let store: Option<(Option<String>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "name", "serviceId" FROM "DataStore" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let (store_name, service_id) = store.unwrap_or_default();
    let store_name = store_name.unwrap_or_default();
    let service_id = service_id.or_else(|| {
        plan.service_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
    });
    let made_for: HashSet<&str> = made.iter().map(|r| r.finding_id.as_str()).collect();
    let rule_lines: Vec<MarkdownText> = plan
        .rules
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|r| {
            r.finding_ids
                .iter()
                .any(|id| made_for.contains(id.as_str()))
        })
        .map(|r| {
            FeedMarkdown::template(
                &["**", "**: ", ""],
                &[
                    MarkdownArg::Text(&r.name),
                    MarkdownArg::Text(&r.description),
                ],
            )
        })
        .collect();
    let proof_lines: Vec<MarkdownText> = plan
        .rules
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter_map(|r| {
            let proof = r.proof.as_ref()?;
            let desc = describe_scrub_rule_proof(proof);
            Some(FeedMarkdown::template(
                &["", " Nothing in the project reads what it hides."],
                &[MarkdownArg::Text(&desc)],
            ))
        })
        .collect();
    let action_lines = scrub_rotate_lines(&plan.places, &store_name);
    let is_secret = plan.places.iter().any(|p| p.is_secret);

    Ok(Some(Containment {
        store_name,
        service_id,
        is_secret,
        content: ContainmentNoticeContent {
            title: proposal_title.to_string(),
            rule_lines,
            proof_lines,
            action_lines,
        },
    }))
}

/// Undoes a `ScrubTelemetry` proposal (`ScrubTelemetryAction.undo`).
pub async fn undo_scrub_telemetry(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    plan_json: Option<&Value>,
    result_json: Option<&Value>,
    props: &InteractionProps,
) -> Result<String, DbError> {
    let made: Vec<ScrubRuleUsed> = read_scrub_result(result_json)
        .into_iter()
        .filter(|r| r.created)
        .collect();
    let mut deleted: HashSet<String> = HashSet::new();
    let mut names: Vec<MarkdownText> = Vec::new();
    for rule in &made {
        if !deleted.insert(rule.scrub_rule_id.clone()) {
            continue;
        }
        delete_scrub_rule(service, pool, project_id, rule, props).await?;
        names.push(FeedMarkdown::template(
            &["**", "**"],
            &[MarkdownArg::Text(&rule.scrub_rule_name)],
        ));
    }
    if let Some(plan) = read_scrub_plan(plan_json) {
        mark_findings(pool, project_id, &plan).await;
    }
    queue_evaluation(pool, project_id).await;

    if names.is_empty() {
        Ok(
            "It made no rule of its own, so nothing was deleted. The store is being checked again."
                .to_string(),
        )
    } else {
        let args: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
        let joined = FeedMarkdown::join(&args, ", ");
        Ok(FeedMarkdown::template(
            &[
                "Scrub rules deleted: ",
                ". The store is being checked again.",
            ],
            &[MarkdownArg::Markdown(&joined)],
        )
        .as_str()
        .to_string())
    }
}

#[cfg(test)]
mod failed_read_tests {
    use super::*;

    /// Regression for #21808 (Site 3): `is_finding_there` propagates DB read failures as `Err`
    /// instead of returning `false` and skipping the scrub rule.
    #[tokio::test]
    async fn is_finding_there_returns_err_on_db_failure() -> Result<(), Box<dyn std::error::Error>>
    {
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let res = is_finding_there(
            &dead_pool,
            Uuid::new_v4(),
            Uuid::new_v4(),
            &Uuid::new_v4().to_string(),
        )
        .await;
        assert!(matches!(res, Err(DbError::Database(_))), "{res:?}");
        Ok(())
    }
}
