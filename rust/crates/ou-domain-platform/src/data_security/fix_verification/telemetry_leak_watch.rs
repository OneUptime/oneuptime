//! A merged code fix of a telemetry leak, followed to production (Node's
//! `TelemetryLeakFixWatch.ts`, #10368, #10832, #10926, at `9d77202ce4e`).
//!
//! 1. First check captures `TelemetryLeakFixBaseline`: the telemetry stores of one service/RUM
//!    app, the places their data was found, covering scrub/metric rules, and the old version's
//!    traffic in the hour the leak was last seen.
//! 2. Waits for a recorded deploy shipping the merge commit, writes `FixShipped` on the issues.
//! 3. Hourly from the rollout grace on, checks scrub-rule value counts and uncovered/redacted
//!    places in the deployed version's records; resolves issues as `FixedInCode` on `Verified`,
//!    or notes `FixRegressed`/`FixUnverifiable`.
//! 4. Hourly (`watch_verified_fixes`), checks verified telemetry-leak fixes for the leak coming
//!    back (kept rules firing again, metric redactions appearing again, or scanner seeing the
//!    finding again after `fixedAt`) and calls `mark_came_back`.

use ou_runtime::job_failures::one_failed;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_ai::code_fix::fix_production::check::{FixProductionCheck, FixProductionStatus};
use ou_ai::code_fix::fix_production::data_security_target::{
    read_data_security_target_of_fix, DataSecurityFixTargetRead,
};
use ou_ai::code_fix::fix_production::telemetry_leak_verdict::{
    decide_telemetry_leak_baseline, decide_telemetry_leak_verdict, TelemetryLeakMeasure,
    TelemetryLeakTraffic, TELEMETRY_LEAK_FIX_THRESHOLDS,
};
use ou_ai::code_fix::fix_production::verdict::{
    decide_deploy_wait, is_measure_due, watched_milliseconds, FixProductionVerdict, HOUR_IN_MS,
};
use ou_ai::code_fix::fix_production::verifier::{
    since_deploy_window_start, FixProductionVerifier, FollowedFix, ShippedFix, VerifierRun,
    RUN_TIME_BUDGET,
};
use ou_ai::AiError;
use ou_database_agent::rows::js_date_parse;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_workers::execution::JobDeadline;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::telemetry_leak_reads::{
    count_records, find_data_at_places, is_readable_leak_place, leak_place_source, leak_store_noun,
    leak_traffic_source, read_values_changed, to_leak_place_to_read, LeakPlaceToRead,
    TelemetryLeakFixMetricRule, TelemetryLeakFixPlace, METRIC_RULE_REDACT_ATTRIBUTE,
};
use crate::data_security::checks::{
    is_telemetry_finding_check, telemetry_check_of_data_type, CheckedFinding,
    FINDING_FRESHNESS_IN_DAYS,
};
use crate::data_security::content_scan::setup::scan_setup;
use crate::data_security::feed::{GRAY_500, ORANGE_500, RED_500};
use crate::data_security::issue_resolutions::{
    mark_came_back, mark_fixed_in_code, note_on_issues, resolution_fix_of, RegressionRecord,
    ResolutionRule,
};
use crate::data_security::reconciler::status;
use crate::data_security::resolution::{describe_pull_request, resolved, ResolutionDetails};
use crate::data_security::telemetry::occurrences::telemetry_store_owner_id;
use crate::data_security::telemetry::scanner::TelemetrySampleSource;
use crate::data_security::telemetry::scrub_it::METRIC_REDACT_REPLACEMENT;
use crate::data_security::telemetry_scrub_coverage::{
    find_covering_scrub_rule, scrub_coverage, CoveringScrubRule, ScrubCoverage,
    TelemetryFindingReference,
};
use crate::data_security::telemetry_scrub_target::ScrubRuleSignal;

/// The most findings of one store a fix is watched at (`MAX_LEAK_PLACES_PER_STORE`).
pub const MAX_LEAK_PLACES_PER_STORE: i64 = 200;
/// What the hourly watch over verified fixes keeps its place under.
const WATCH_VERIFIED_FIXES: &str = "DataSecurity:WatchVerifiedLeakFixes";

/// One telemetry store a leak fix watches (`TelemetryLeakFixStore`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFixStore {
    pub data_store_id: String,
    pub kind: String,
    pub issue_ids: Vec<String>,
    pub places: Vec<TelemetryLeakFixPlace>,
    pub records_before: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records_before_hour: Option<String>,
}

/// Pre-merge baseline of a telemetry-leak code fix (`TelemetryLeakFixBaseline`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLeakFixBaseline {
    pub service_id: String,
    pub stores: Vec<TelemetryLeakFixStore>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub values_changed_before: u64,
    pub from: String,
    pub to: String,
}

/// Whether one kind of record names the deploy's version (`SourceVersion`).
#[derive(Debug, Clone, Default)]
pub struct SourceVersion {
    pub version: Option<String>,
    pub records: Option<u64>,
}

struct StoreToWatch {
    id: Uuid,
    kind: String,
    service_id: Option<Uuid>,
    store_key: Option<String>,
    issue_ids: Vec<String>,
}

fn db_err(error: impl std::fmt::Display) -> AiError {
    AiError::Internal(format!("TelemetryLeakFixWatch database error: {error}"))
}

fn to_iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Collects deduplicated log/trace scrub rule IDs across watched stores (`ruleIdsOf`).
pub fn rule_ids_of(stores: &[TelemetryLeakFixStore]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut ids = Vec::new();
    for store in stores {
        for place in &store.places {
            for id in &place.scrub_rule_ids {
                if seen.insert(id.clone()) {
                    ids.push(id.clone());
                }
            }
        }
    }
    ids
}

/// Places on `store` not covered by a log/trace scrub rule (`uncoveredPlacesOf`).
pub fn uncovered_places_of(store: &TelemetryLeakFixStore) -> Vec<&TelemetryLeakFixPlace> {
    store
        .places
        .iter()
        .filter(|place| place.scrub_rule_ids.is_empty())
        .collect()
}

/// All Data Security issue UUIDs in `baseline` (`issueIdsOf`).
pub fn issue_ids_of(baseline: &TelemetryLeakFixBaseline) -> Vec<Uuid> {
    baseline
        .stores
        .iter()
        .flat_map(|store| store.issue_ids.iter())
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect()
}

/// All finding UUIDs in `baseline` (`findingIdsOf`).
pub fn finding_ids_of(baseline: &TelemetryLeakFixBaseline) -> Vec<Uuid> {
    baseline
        .stores
        .iter()
        .flat_map(|store| store.places.iter())
        .filter_map(|place| Uuid::parse_str(&place.finding_id).ok())
        .collect()
}

/// Groups a store's places by their ClickHouse sample source (`placesBySource`).
pub fn places_by_source<'a>(
    store_kind: &str,
    places: &[&'a TelemetryLeakFixPlace],
) -> BTreeMap<TelemetrySampleSource, Vec<&'a TelemetryLeakFixPlace>> {
    let mut by_source: BTreeMap<TelemetrySampleSource, Vec<&'a TelemetryLeakFixPlace>> =
        BTreeMap::new();
    for &place in places {
        if let Some(source) = leak_place_source(Some(store_kind), &place.location) {
            by_source.entry(source).or_default().push(place);
        }
    }
    by_source
}

/// Main verification entrypoint for a `TelemetryLeak` fix (`TelemetryLeakFixWatch.verify`).
pub async fn verify_telemetry_leak(
    verifier: &FixProductionVerifier,
    fix: &mut FollowedFix,
    run: &mut VerifierRun,
) -> Result<(), AiError> {
    let pool = verifier.pool();
    let service = verifier.db();
    let clickhouse = verifier.clickhouse();
    let merged_at = fix.merged_at_of(run.now);
    let mut baseline: Option<TelemetryLeakFixBaseline> = fix.baseline("telemetryLeak");

    if baseline.is_none() {
        let target = read_data_security_target_of_fix(pool, fix)
            .await
            .map_err(db_err)?;
        let Some(target) = target else {
            verifier
                .settle(
                    fix,
                    run,
                    FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The Data Security issue this fix was opened for no longer exists, so whether the service still writes its data cannot be told.",
                    ),
                    None,
                )
                .await?;
            return Ok(());
        };
        let is_over = decide_deploy_wait(merged_at, run.now).is_some();
        let measured = read_baseline(
            pool,
            clickhouse,
            fix.project_id,
            &target,
            merged_at,
            run.now,
        )
        .await;
        let Some(read) = verifier
            .read_or_settle(
                fix,
                run,
                is_over,
                "The telemetry of the issue's service could not be read in the 14 days after the fix merged, so whether the fix stopped the leak cannot be told.",
                measured,
            )
            .await?
        else {
            return Ok(());
        };
        match read {
            Ok(captured) => {
                verifier
                    .save_baseline(fix, "telemetryLeak", json!(captured))
                    .await?;
                baseline = Some(captured);
            }
            Err(verdict) => {
                verifier.settle(fix, run, verdict, None).await?;
                return Ok(());
            }
        }
    }

    let Some(baseline) = baseline else {
        return Ok(());
    };
    let service_id = Uuid::parse_str(&baseline.service_id).map_err(|_| {
        AiError::Internal(format!(
            "TelemetryLeakFixWatch invalid baseline serviceId: {}",
            baseline.service_id
        ))
    })?;
    let Some(shipped) = verifier
        .await_deploy(fix, run, Some(service_id), merged_at)
        .await?
    else {
        return Ok(());
    };

    if shipped.is_new {
        note_shipped(pool, service, fix, &baseline, &shipped).await;
    }

    let watched = watched_milliseconds(
        shipped.deployed_at,
        run.now,
        TELEMETRY_LEAK_FIX_THRESHOLDS.rollout_grace_minutes,
    );
    if !shipped.is_new
        && (watched <= 0
            || !is_measure_due(watched, 0, TELEMETRY_LEAK_FIX_THRESHOLDS.max_watch_days))
    {
        return Ok(());
    }

    let is_over = watched >= TELEMETRY_LEAK_FIX_THRESHOLDS.max_watch_days * 24 * HOUR_IN_MS;
    let measured = measure(verifier, fix, &baseline, &shipped, run.now).await;
    let Some(measure) = verifier
        .read_or_settle(
            fix,
            run,
            is_over,
            "The deployed fix's telemetry could not be read before the watch ended, so whether it stopped the leak cannot be told.",
            measured,
        )
        .await?
    else {
        return Ok(());
    };

    let verdict =
        decide_telemetry_leak_verdict(shipped.deployed_at, run.now, &shipped.label(), &measure);
    let status_changed = fix.production_status.as_deref() != Some(verdict.status.as_str());
    verifier
        .settle(
            fix,
            run,
            verdict.clone(),
            shipped.is_new.then_some(&shipped),
        )
        .await?;

    if !status_changed {
        return Ok(());
    }

    match verdict.status {
        FixProductionStatus::Verified => {
            mark_fixed(pool, service, fix, &baseline, &shipped, run.now)
                .await
                .map_err(AiError::Internal)?;
        }
        FixProductionStatus::Regressed | FixProductionStatus::Unverifiable => {
            note_verdict(pool, service, fix, &baseline, &verdict).await;
        }
        _ => {}
    }

    Ok(())
}

/// Captures a telemetry-leak baseline once (`TelemetryLeakFixWatch.readBaseline`).
/// Returns `Ok(Ok(baseline))` when watchable, `Ok(Err(verdict))` when immediately unverifiable,
/// or `Err(error)` on transient read error.
pub async fn read_baseline(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    target: &DataSecurityFixTargetRead,
    merged_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<Result<TelemetryLeakFixBaseline, FixProductionVerdict>, String> {
    let stores = read_stores(pool, project_id, &target.issue_ids)
        .await
        .map_err(|e| e.to_string())?;
    let Some(first) = stores.first() else {
        return Ok(Err(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "The telemetry store of the issue this fix was opened for no longer exists, so whether its service still writes the data cannot be told.",
        )));
    };
    let Some(service_id) = telemetry_store_owner_id(
        Some(&first.kind),
        first.service_id,
        first.store_key.as_deref(),
    ) else {
        return Ok(Err(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "The telemetry store of the issue this fix was opened for no longer exists, so whether its service still writes the data cannot be told.",
        )));
    };

    let coverage = scrub_coverage(pool, project_id)
        .await
        .map_err(|e| e.to_string())?;
    let mut watched_stores: Vec<TelemetryLeakFixStore> = Vec::new();
    let mut place_count = 0usize;
    let mut unreadable = 0usize;

    for watched in &stores {
        if telemetry_store_owner_id(
            Some(&watched.kind),
            watched.service_id,
            watched.store_key.as_deref(),
        )
        .as_deref()
            != Some(service_id.as_str())
        {
            continue;
        }
        let places = read_places(pool, project_id, watched, &coverage, &service_id, now)
            .await
            .map_err(|e| e.to_string())?;
        let readable: Vec<TelemetryLeakFixPlace> = places
            .iter()
            .filter(|place| is_readable_leak_place(Some(&watched.kind), place))
            .cloned()
            .collect();
        place_count += places.len();
        unreadable += places.len().saturating_sub(readable.len());
        if readable.is_empty() {
            continue;
        }

        let locations: Vec<String> = readable.iter().map(|p| p.location.clone()).collect();
        let source = leak_traffic_source(Some(&watched.kind), &locations);
        let (records_before, hour) = read_records_before(
            clickhouse,
            project_id,
            &watched.kind,
            source,
            &service_id,
            &readable,
            merged_at,
        )
        .await?;

        watched_stores.push(TelemetryLeakFixStore {
            data_store_id: watched.id.to_string(),
            kind: watched.kind.clone(),
            issue_ids: watched.issue_ids.clone(),
            places: readable,
            records_before,
            records_before_hour: Some(to_iso(hour)),
        });
    }

    if let Some(nothing) = decide_telemetry_leak_baseline(place_count, unreadable) {
        return Ok(Err(nothing));
    }

    let from = merged_at - Duration::days(TELEMETRY_LEAK_FIX_THRESHOLDS.baseline_days);
    let rule_ids = rule_ids_of(&watched_stores);
    let changed_before = read_values_changed(
        clickhouse,
        project_id,
        &service_id,
        &rule_ids,
        from,
        Some(merged_at),
        None,
    )
    .await?;

    Ok(Ok(TelemetryLeakFixBaseline {
        service_id,
        stores: watched_stores,
        task_id: target.task_id.map(|id| id.to_string()),
        values_changed_before: changed_before.values_changed,
        from: to_iso(from),
        to: to_iso(merged_at),
    }))
}

async fn read_stores(
    pool: &PgPool,
    project_id: Uuid,
    issue_ids: &[Uuid],
) -> Result<Vec<StoreToWatch>, sqlx::Error> {
    if issue_ids.is_empty() {
        return Ok(Vec::new());
    }
    let issues: Vec<(Uuid, Option<Uuid>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "dataStoreId", "checkId" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(issue_ids)
    .fetch_all(pool)
    .await?;

    let mut issues_by_store: HashMap<Uuid, Vec<String>> = HashMap::new();
    for (issue_id, data_store_id, check_id) in issues {
        let Some(store_id) = data_store_id else {
            continue;
        };
        if !check_id.as_deref().is_some_and(is_telemetry_finding_check) {
            continue;
        }
        issues_by_store
            .entry(store_id)
            .or_default()
            .push(issue_id.to_string());
    }
    if issues_by_store.is_empty() {
        return Ok(Vec::new());
    }

    let store_ids: Vec<Uuid> = issues_by_store.keys().copied().collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "kind", "serviceId", "storeKey" FROM "DataStore"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&store_ids)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let kind: Option<String> = row.try_get("kind")?;
        let service_id: Option<Uuid> = row.try_get("serviceId")?;
        let store_key: Option<String> = row.try_get("storeKey")?;
        out.push(StoreToWatch {
            id,
            kind: kind.unwrap_or_default(),
            service_id,
            store_key,
            issue_ids: issues_by_store.remove(&id).unwrap_or_default(),
        });
    }
    Ok(out)
}

async fn read_places(
    pool: &PgPool,
    project_id: Uuid,
    store: &StoreToWatch,
    coverage: &ScrubCoverage,
    service_id: &str,
    now: DateTime<Utc>,
) -> Result<Vec<TelemetryLeakFixPlace>, sqlx::Error> {
    let issue_uuids: Vec<Uuid> = store
        .issue_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let check_ids: HashSet<String> = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "checkId" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&issue_uuids)
    .fetch_all(pool)
    .await?
    .into_iter()
    .flatten()
    .collect();

    let rows = sqlx::query(
        r#"SELECT "_id", "dataTypeId", "location", "confidence", "matchCount",
                  "isConfirmed", "isAiSuggested", "isScrubbed", "fixedAt", "lastSeenAt",
                  "isFoundByModel", "isFoundByContext"
           FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "dataStoreId" = $2
             AND "isSuppressed" = false AND "lastSeenAt" >= $3 AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(store.id)
    .bind(now - Duration::days(FINDING_FRESHNESS_IN_DAYS))
    .bind(MAX_LEAK_PLACES_PER_STORE)
    .fetch_all(pool)
    .await?;

    let mut places: Vec<TelemetryLeakFixPlace> = Vec::new();
    let mut metric_rules: HashMap<String, CoveringScrubRule> = HashMap::new();

    for row in rows {
        let finding_id: Uuid = row.try_get("_id")?;
        let data_type_id: Option<String> = row.try_get("dataTypeId")?;
        let location: Option<String> = row.try_get("location")?;
        let (Some(data_type_id), Some(location)) = (
            data_type_id.filter(|s| !s.is_empty()),
            location.filter(|s| !s.is_empty()),
        ) else {
            continue;
        };
        if !check_ids.contains(telemetry_check_of_data_type(&data_type_id)) {
            continue;
        }
        let confidence: Option<String> = row.try_get("confidence")?;
        let match_count: i32 = row.try_get::<Option<i32>, _>("matchCount")?.unwrap_or(0);
        let is_confirmed: bool = row
            .try_get::<Option<bool>, _>("isConfirmed")?
            .unwrap_or(false);
        let is_ai_suggested: bool = row
            .try_get::<Option<bool>, _>("isAiSuggested")?
            .unwrap_or(false);
        let is_scrubbed: bool = row
            .try_get::<Option<bool>, _>("isScrubbed")?
            .unwrap_or(false);
        let fixed_at: Option<DateTime<Utc>> = row.try_get("fixedAt")?;
        let checked = CheckedFinding {
            confidence: confidence.as_deref(),
            match_count: i64::from(match_count),
            is_confirmed,
            is_ai_suggested,
            is_scrubbed,
            is_fixed: fixed_at.is_some(),
        };
        if !(checked.is_unscrubbed_telemetry() || checked.is_contained_telemetry()) {
            continue;
        }

        let is_found_by_model: Option<bool> = row.try_get("isFoundByModel")?;
        let is_found_by_context: Option<bool> = row.try_get("isFoundByContext")?;
        let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt")?;
        let rule = find_covering_scrub_rule(
            coverage,
            &TelemetryFindingReference {
                kind: &store.kind,
                data_type_id: &data_type_id,
                location: &location,
                service_id: Some(service_id),
                is_found_by_context,
                is_found_by_model,
            },
        );

        let is_metric_rule = rule.is_some_and(|r| r.signal == ScrubRuleSignal::Metric);
        let scrub_rule_ids = match rule {
            Some(r) if matches!(r.signal, ScrubRuleSignal::Log | ScrubRuleSignal::Trace) => {
                vec![r.id.clone()]
            }
            _ => Vec::new(),
        };
        let metric_rule = if let Some(r) = rule.filter(|_| is_metric_rule) {
            metric_rules.insert(r.id.clone(), r.clone());
            Some(TelemetryLeakFixMetricRule {
                id: r.id.clone(),
                rule_type: r.pattern_type.clone(),
                replacement: None,
            })
        } else {
            None
        };

        places.push(TelemetryLeakFixPlace {
            finding_id: finding_id.to_string(),
            data_type_id,
            location,
            scrub_rule_ids,
            last_seen_at: last_seen_at.map(to_iso),
            metric_rule,
            is_found_by_model: (is_found_by_model == Some(true)).then_some(true),
        });
    }

    if metric_rules.is_empty() {
        return Ok(places);
    }

    let redact_ids: Vec<Uuid> = metric_rules
        .values()
        .filter(|rule| rule.pattern_type == METRIC_RULE_REDACT_ATTRIBUTE)
        .filter_map(|rule| Uuid::parse_str(&rule.id).ok())
        .collect();
    let replacements = read_redact_replacements(pool, project_id, &redact_ids).await?;

    for place in &mut places {
        if let Some(metric_rule) = place
            .metric_rule
            .as_mut()
            .filter(|r| r.rule_type == METRIC_RULE_REDACT_ATTRIBUTE)
        {
            let replacement = replacements
                .get(&metric_rule.id.to_lowercase())
                .cloned()
                .unwrap_or_else(|| METRIC_REDACT_REPLACEMENT.to_string());
            metric_rule.replacement = Some(replacement);
        }
    }

    Ok(places)
}

async fn read_redact_replacements(
    pool: &PgPool,
    project_id: Uuid,
    rule_ids: &[Uuid],
) -> Result<HashMap<String, String>, sqlx::Error> {
    if rule_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "redactReplacement" FROM "MetricPipelineRule"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(rule_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, rep)| {
            rep.filter(|s| !s.is_empty())
                .map(|r| (id.to_string().to_lowercase(), r))
        })
        .collect())
}

async fn read_records_before(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    store_kind: &str,
    source: Option<TelemetrySampleSource>,
    service_id: &str,
    places: &[TelemetryLeakFixPlace],
    merged_at: DateTime<Utc>,
) -> Result<(u64, DateTime<Utc>), String> {
    let last_seen_ms = places
        .iter()
        .filter_map(|place| place.last_seen_at.as_deref().and_then(js_date_parse))
        .max()
        .unwrap_or(0);
    let mut hours: Vec<DateTime<Utc>> = Vec::new();
    if last_seen_ms > 0 && last_seen_ms <= merged_at.timestamp_millis() {
        let floored = last_seen_ms.div_euclid(HOUR_IN_MS) * HOUR_IN_MS;
        if let Some(hour) = DateTime::from_timestamp_millis(floored) {
            hours.push(hour);
        }
    }
    let fallback_hour = merged_at - Duration::hours(1);
    hours.push(fallback_hour);

    for &hour in &hours {
        let records = count_records(
            clickhouse,
            project_id,
            store_kind,
            source,
            service_id,
            hour,
            hour + Duration::hours(1),
            None,
        )
        .await?;
        if records > 0 {
            return Ok((records, hour));
        }
    }
    Ok((0, fallback_hour))
}

/// Measures a deployed telemetry-leak fix (`TelemetryLeakFixWatch.measure`).
pub async fn measure(
    verifier: &FixProductionVerifier,
    fix: &FollowedFix,
    baseline: &TelemetryLeakFixBaseline,
    shipped: &ShippedFix,
    now: DateTime<Utc>,
) -> Result<TelemetryLeakMeasure, String> {
    let pool = verifier.pool();
    let clickhouse = verifier.clickhouse();
    let project_id = fix.project_id;
    let service_uuid = Uuid::parse_str(&baseline.service_id).ok();
    let version = verifier
        .version_to_read(project_id, service_uuid, shipped, now)
        .await?;
    let since = since_deploy_window_start(shipped, version.as_deref());
    let rule_ids = rule_ids_of(&baseline.stores);
    let changed = read_values_changed(
        clickhouse,
        project_id,
        &baseline.service_id,
        &rule_ids,
        since,
        None,
        version.as_deref(),
    )
    .await?;

    let has_uncovered = baseline
        .stores
        .iter()
        .any(|store| !uncovered_places_of(store).is_empty());
    let setup = if has_uncovered {
        Some(
            scan_setup(pool, project_id, "", now)
                .await
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };

    let mut known_versions: HashMap<TelemetrySampleSource, SourceVersion> = HashMap::new();
    let mut traffic: Vec<TelemetryLeakTraffic> = Vec::new();
    let mut records_read = 0u64;
    let mut records_with_data = 0u64;

    for store in &baseline.stores {
        let uncovered = uncovered_places_of(store);
        if !uncovered.is_empty() {
            if let Some(setup) = setup.as_ref() {
                for (source, places) in places_by_source(&store.kind, &uncovered) {
                    let source_version = read_source_version(
                        clickhouse,
                        project_id,
                        &baseline.service_id,
                        &store.kind,
                        source,
                        shipped,
                        now,
                        &mut known_versions,
                    )
                    .await?;
                    let read_places: Vec<LeakPlaceToRead> =
                        places.iter().map(|p| to_leak_place_to_read(p)).collect();
                    let found = find_data_at_places(
                        clickhouse,
                        project_id,
                        &store.kind,
                        &baseline.service_id,
                        &read_places,
                        since_deploy_window_start(shipped, source_version.version.as_deref()),
                        now,
                        source_version.version.as_deref(),
                        setup,
                    )
                    .await?;
                    records_read += found.records_read;
                    records_with_data += found.records_with_data;
                }
            }
        }

        let locations: Vec<String> = store.places.iter().map(|p| p.location.clone()).collect();
        let traffic_source = leak_traffic_source(Some(&store.kind), &locations);
        let traffic_version = match traffic_source {
            Some(source) => {
                read_source_version(
                    clickhouse,
                    project_id,
                    &baseline.service_id,
                    &store.kind,
                    source,
                    shipped,
                    now,
                    &mut known_versions,
                )
                .await?
            }
            None => SourceVersion::default(),
        };
        let since_records = match traffic_version.records {
            Some(records) => records,
            None => {
                count_records(
                    clickhouse,
                    project_id,
                    &store.kind,
                    traffic_source,
                    &baseline.service_id,
                    since_deploy_window_start(shipped, traffic_version.version.as_deref()),
                    now,
                    traffic_version.version.as_deref(),
                )
                .await?
            }
        };

        traffic.push(TelemetryLeakTraffic {
            noun: leak_store_noun(Some(&store.kind), &locations).to_string(),
            before: store.records_before,
            since: since_records,
        });
    }

    Ok(TelemetryLeakMeasure {
        values_changed: changed.values_changed,
        records_read,
        records_with_data,
        has_rules: !rule_ids.is_empty(),
        has_uncovered_places: has_uncovered,
        traffic,
    })
}

#[allow(clippy::too_many_arguments)]
async fn read_source_version(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    service_id: &str,
    store_kind: &str,
    source: TelemetrySampleSource,
    shipped: &ShippedFix,
    now: DateTime<Utc>,
    known: &mut HashMap<TelemetrySampleSource, SourceVersion>,
) -> Result<SourceVersion, String> {
    if let Some(seen) = known.get(&source) {
        return Ok(seen.clone());
    }
    let mut read = SourceVersion::default();
    if let Some(deployed_version) = shipped
        .deployed_version
        .as_deref()
        .filter(|v| !v.is_empty())
    {
        let records = count_records(
            clickhouse,
            project_id,
            store_kind,
            Some(source),
            service_id,
            shipped.deployed_at,
            now,
            Some(deployed_version),
        )
        .await?;
        if records > 0 {
            read = SourceVersion {
                version: Some(deployed_version.to_string()),
                records: Some(records),
            };
        }
    }
    known.insert(source, read.clone());
    Ok(read)
}

async fn read_kept_rules(
    pool: &PgPool,
    project_id: Uuid,
    rule_ids: &[String],
) -> Result<Vec<ResolutionRule>, sqlx::Error> {
    let uuids: Vec<Uuid> = rule_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if uuids.is_empty() {
        return Ok(Vec::new());
    }
    let log_rules: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "LogScrubRule"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&uuids)
    .fetch_all(pool)
    .await?;
    let trace_rules: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "TraceScrubRule"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&uuids)
    .fetch_all(pool)
    .await?;

    let mut rules = Vec::with_capacity(log_rules.len() + trace_rules.len());
    for (id, name) in log_rules {
        rules.push(ResolutionRule {
            id: id.to_string(),
            signal: "log".to_string(),
            name: name.unwrap_or_default(),
        });
    }
    for (id, name) in trace_rules {
        rules.push(ResolutionRule {
            id: id.to_string(),
            signal: "trace".to_string(),
            name: name.unwrap_or_default(),
        });
    }
    Ok(rules)
}

async fn mark_fixed(
    pool: &PgPool,
    service: &PgService,
    fix: &FollowedFix,
    baseline: &TelemetryLeakFixBaseline,
    shipped: &ShippedFix,
    verified_at: DateTime<Utc>,
) -> Result<(), String> {
    let task_id = baseline
        .task_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let resolution_fix = resolution_fix_of(
        fix,
        task_id,
        shipped.deployed_version.as_deref(),
        shipped.deployed_commit_sha.as_deref(),
        Some(shipped.deployed_at),
    );
    let kept_rules = read_kept_rules(pool, fix.project_id, &rule_ids_of(&baseline.stores))
        .await
        .map_err(|err| err.to_string())?;
    mark_fixed_in_code(
        pool,
        service,
        fix.project_id,
        &issue_ids_of(baseline),
        &resolution_fix,
        verified_at,
        &kept_rules,
        &finding_ids_of(baseline),
    )
    .await;
    Ok(())
}

async fn note_shipped(
    pool: &PgPool,
    service: &PgService,
    fix: &FollowedFix,
    baseline: &TelemetryLeakFixBaseline,
    shipped: &ShippedFix,
) {
    let fix_map = resolution_fix_of(fix, None, None, None, None).to_map();
    let pr = describe_pull_request(Some(&fix_map));
    let deploy = shipped.label();
    let line = FeedMarkdown::template(
        &[
            "The fix in ",
            " merged and shipped in ",
            ". OneUptime is watching whether the new version still writes the data: the issue counts as fixed once it has run a day, over as much traffic as the old version sent in the hour the leak was last seen.",
        ],
        &[MarkdownArg::Markdown(&pr), MarkdownArg::Text(&deploy)],
    );
    note_on_issues(
        pool,
        service,
        fix.project_id,
        &issue_ids_of(baseline),
        "FixShipped",
        None,
        ORANGE_500,
        line.as_str(),
        None,
    )
    .await;
}

async fn note_verdict(
    pool: &PgPool,
    service: &PgService,
    fix: &FollowedFix,
    baseline: &TelemetryLeakFixBaseline,
    verdict: &FixProductionVerdict,
) {
    let fix_map = resolution_fix_of(fix, None, None, None, None).to_map();
    let pr = describe_pull_request(Some(&fix_map));
    let is_regressed = verdict.status == FixProductionStatus::Regressed;
    let line = if is_regressed {
        FeedMarkdown::template(
            &["The fix in ", " did not stop the leak. ", ""],
            &[
                MarkdownArg::Markdown(&pr),
                MarkdownArg::Text(&verdict.summary),
            ],
        )
    } else {
        FeedMarkdown::template(
            &[
                "OneUptime could not tell whether the fix in ",
                " stopped the leak. ",
                "",
            ],
            &[
                MarkdownArg::Markdown(&pr),
                MarkdownArg::Text(&verdict.summary),
            ],
        )
    };
    note_on_issues(
        pool,
        service,
        fix.project_id,
        &issue_ids_of(baseline),
        if is_regressed {
            "FixRegressed"
        } else {
            "FixUnverifiable"
        },
        is_regressed.then_some("IssueFixRegressed"),
        if is_regressed { RED_500 } else { GRAY_500 },
        line.as_str(),
        None,
    )
    .await;
}

/// Every hour, whether the leak of a verified `TelemetryLeak` fix has come back, for all of them
/// (both AI fixes and linked Data Security fixes) (`TelemetryLeakFixWatch.watchVerifiedFixes`):
/// in turn, from after the one the last run came to, while there is time. How many it left to the
/// next run.
pub async fn watch_verified_fixes(
    verifier: &FixProductionVerifier,
    run: &mut VerifierRun,
    started: Instant,
    out_of_time: &(dyn Fn() -> bool + Sync),
) -> usize {
    let fixes: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AIAgentTaskPullRequest"
           WHERE "productionCheck" = $1 AND "productionStatus" = $2 AND "deletedAt" IS NULL
           UNION ALL
           SELECT "_id" FROM "DataSecurityIssuePullRequest"
           WHERE "productionCheck" = $1 AND "productionStatus" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(FixProductionCheck::TelemetryLeak.as_str())
    .bind(FixProductionStatus::Verified.as_str())
    .fetch_all(verifier.pool())
    .await;
    let fixes = match fixes {
        Ok(fixes) => fixes,
        Err(error) => {
            tracing::error!(
                "Fix verification: could not read the verified telemetry leak fixes to watch: {error}"
            );
            return 0;
        }
    };

    let last = match verifier.cache() {
        Some(cache) => read_cursor(cache, WATCH_VERIFIED_FIXES).await,
        None => None,
    };
    let fixes = order_for_rotation(fixes, |id| Some(id.to_string()), last.as_deref());
    let mut rotation = verifier
        .cache()
        .map(|cache| RotationRun::new(cache, WATCH_VERIFIED_FIXES));
    let total = fixes.len();
    for (index, (key, fix_id)) in fixes.into_iter().enumerate() {
        if started.elapsed() >= RUN_TIME_BUDGET || out_of_time() {
            let left = total - index;
            tracing::warn!(
                "Fix verification: out of time with {left} fixed telemetry leak(s) not looked at again; the next hour's watch goes on with them."
            );
            return left;
        }
        if let Some(rotation) = rotation.as_mut() {
            rotation.begin(&key, &JobDeadline::none()).await;
        }
        if let Err(error) = watch_fix(verifier, fix_id, run.now).await {
            tracing::error!(
                "Fix verification: could not watch verified fix {fix_id} for its leak coming back; it is watched again next hour: {error}"
            );
            one_failed("verified fixes", &error);
        }
    }
    0
}

/// One of the fixes [`watch_verified_fixes`] found, by what it was measured against. One that is
/// gone meanwhile, or was not measured, is nothing to watch.
async fn watch_fix(
    verifier: &FixProductionVerifier,
    fix_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let fix: Option<(Uuid, Option<Value>)> = sqlx::query_as(
        r#"SELECT "projectId", "productionBaseline" FROM "AIAgentTaskPullRequest"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           UNION ALL
           SELECT "projectId", "productionBaseline" FROM "DataSecurityIssuePullRequest"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(fix_id)
    .fetch_optional(verifier.pool())
    .await
    .map_err(|error| error.to_string())?;
    let Some((project_id, Some(measured))) = fix else {
        return Ok(());
    };
    let Some(baseline) = measured
        .get("telemetryLeak")
        .and_then(|leak| serde_json::from_value::<TelemetryLeakFixBaseline>(leak.clone()).ok())
    else {
        return Ok(());
    };
    watch_verified_fix(verifier, fix_id, project_id, &baseline, now).await
}

/// Checks one verified telemetry-leak fix for the leak coming back (`watchVerifiedFix`).
pub async fn watch_verified_fix(
    verifier: &FixProductionVerifier,
    fix_id: Uuid,
    project_id: Uuid,
    baseline: &TelemetryLeakFixBaseline,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let pool = verifier.pool();
    let service = verifier.db();
    let clickhouse = verifier.clickhouse();
    let issue_ids = issue_ids_of(baseline);
    if issue_ids.is_empty() {
        return Ok(());
    }

    let issues: Vec<(Uuid, Option<Uuid>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "dataStoreId", "resolutionDetails"
           FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "_id" = ANY($2)
             AND "status" = $3 AND "resolution" = $4 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&issue_ids)
    .bind(status::RESOLVED)
    .bind(resolved::FIXED_IN_CODE)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let fix_id_str = fix_id.to_string();
    for (issue_id, data_store_id, resolution_details) in issues {
        let details = ResolutionDetails::read(resolution_details.as_ref());
        let details_json = details.to_json();
        let store_id_str = data_store_id.map(|id| id.to_string()).unwrap_or_default();
        let Some(store) = baseline
            .stores
            .iter()
            .find(|candidate| candidate.data_store_id == store_id_str)
        else {
            continue;
        };
        let verified_at = details_json
            .get("at")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let Some(verified_at) = verified_at else {
            continue;
        };
        let resolution_pr_id = details
            .fix()
            .and_then(|fix| fix.get("pullRequestId"))
            .and_then(Value::as_str);
        if resolution_pr_id != Some(fix_id_str.as_str()) || details.regression().is_some() {
            continue;
        }

        let kept_rule_ids: Vec<String> = details_json
            .get("scrubRules")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();

        let Some(came_back) = read_coming_back(
            pool,
            clickhouse,
            project_id,
            &baseline.service_id,
            store,
            &kept_rule_ids,
            verified_at,
            now,
        )
        .await?
        else {
            continue;
        };

        let regression = RegressionRecord {
            at: now,
            version: came_back,
            fix: details.fix().cloned(),
        };
        let finding_ids: Vec<Uuid> = store
            .places
            .iter()
            .filter_map(|p| Uuid::parse_str(&p.finding_id).ok())
            .collect();
        mark_came_back(
            pool,
            service,
            project_id,
            issue_id,
            resolution_details.as_ref(),
            &regression,
            &finding_ids,
        )
        .await;
    }

    Ok(())
}

/// Returns `Ok(Some(version_opt))` when the leak came back since `verified_at`, or `Ok(None)`
/// when it did not (`TelemetryLeakFixWatch.readComingBack`).
#[allow(clippy::too_many_arguments)]
async fn read_coming_back(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    service_id: &str,
    store: &TelemetryLeakFixStore,
    kept_rule_ids: &[String],
    verified_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<Option<Option<String>>, String> {
    let changed = read_values_changed(
        clickhouse,
        project_id,
        service_id,
        kept_rule_ids,
        verified_at,
        None,
        None,
    )
    .await?;
    if changed.values_changed > 0 {
        return Ok(Some(changed.versions.into_iter().next()));
    }

    // Metric place hidden by RedactAttribute: read records for the replacement under the key.
    let redacted: Vec<LeakPlaceToRead> = store
        .places
        .iter()
        .filter(|place| {
            place
                .metric_rule
                .as_ref()
                .is_some_and(|rule| rule.rule_type == METRIC_RULE_REDACT_ATTRIBUTE)
        })
        .map(to_leak_place_to_read)
        .collect();
    if !redacted.is_empty() {
        let setup = scan_setup(pool, project_id, "", now)
            .await
            .map_err(|e| e.to_string())?;
        let masked = find_data_at_places(
            clickhouse,
            project_id,
            &store.kind,
            service_id,
            &redacted,
            verified_at,
            now,
            None,
            &setup,
        )
        .await?;
        if masked.records_with_data > 0 {
            return Ok(Some(masked.versions.into_iter().next()));
        }
    }

    // Findings seen again by the hourly scanner after `fixedAt`.
    let finding_ids: Vec<Uuid> = store
        .places
        .iter()
        .filter_map(|p| Uuid::parse_str(&p.finding_id).ok())
        .collect();
    if finding_ids.is_empty() {
        return Ok(None);
    }
    let findings = sqlx::query(
        r#"SELECT "dataTypeId", "location", "lastSeenAt", "fixedAt", "isFoundByModel"
           FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&finding_ids)
    .bind(MAX_LEAK_PLACES_PER_STORE)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let mut seen_again: Vec<LeakPlaceToRead> = Vec::new();
    for row in findings {
        let fixed_at: Option<DateTime<Utc>> = row.try_get("fixedAt").ok().flatten();
        let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt").ok().flatten();
        if let (Some(fixed), Some(seen)) = (fixed_at, last_seen_at) {
            if seen > fixed {
                let data_type_id: String = row
                    .try_get::<Option<String>, _>("dataTypeId")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let location: String = row
                    .try_get::<Option<String>, _>("location")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let is_found_by_model: bool = row
                    .try_get::<Option<bool>, _>("isFoundByModel")
                    .ok()
                    .flatten()
                    .unwrap_or(false);
                seen_again.push(LeakPlaceToRead {
                    data_type_id,
                    location,
                    redacted_as: None,
                    is_found_by_model,
                });
            }
        }
    }
    if seen_again.is_empty() {
        return Ok(None);
    }

    let setup = scan_setup(pool, project_id, "", now)
        .await
        .map_err(|e| e.to_string())?;
    let found = find_data_at_places(
        clickhouse,
        project_id,
        &store.kind,
        service_id,
        &seen_again,
        verified_at,
        now,
        None,
        &setup,
    )
    .await?;
    Ok(Some(found.versions.into_iter().next()))
}

#[cfg(test)]
mod failed_read_tests {
    use super::*;

    /// Regression for #21808 (Site 3): `read_kept_rules` propagates DB read failures as `Err`
    /// instead of returning an empty rule list.
    #[tokio::test]
    async fn read_kept_rules_returns_err_on_db_failure() -> Result<(), Box<dyn std::error::Error>> {
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let res = read_kept_rules(&dead_pool, Uuid::new_v4(), &[Uuid::new_v4().to_string()]).await;
        assert!(res.is_err(), "failed DB read must return Err, got {res:?}");
        Ok(())
    }
}
