//! PostgreSQL record rewriting for security user erasure
//! (`SecurityUserErasureRecords.ts`, #10908, #11130, #11230, #11231, #11447, #11535).
//!
//! Uses direct `sqlx` queries (NEVER audited `PgService::update`/`delete`) on audited tables so
//! audit logs never retain the erased person's name or old fingerprints.

use super::rederive::{rederive_case_priorities, rederive_series_severity, MatchSeriesRecord};
use super::unnaming::{
    as_description_code, get_description_name_texts, get_erased_risk_keys,
    get_group_value_candidates, get_indicator_confidence_texts, get_stix_indicator_id_of,
    get_title_value_candidates, is_threat_intel_match_of, unname_description, unname_group_value,
    unname_grouping_key, unname_json, unname_json_markdown, unname_kept_event_stamps,
    unname_threat_intel_description, unname_title, unname_value, with_erased_stix_indicator,
    without_indicator_confidence, ErasedName, CORRELATION_SENTENCE_PREFIX,
    GROUP_VALUE_PART_SEPARATOR, MAX_GROUP_VALUE_PARTS, THREAT_INTEL_INDICATOR_NAME_PREFIX,
    THREAT_INTEL_STIX_INDICATOR_PREFIX,
};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_event_alerting::SecurityRecordKind;
use crate::security_signals::{
    all_detection_fingerprints, detection_fingerprint, entity_case_grouping_key,
    entity_risk_fingerprint, erased_indicator_id_of, get_finding_uid_places, get_firing_key_places,
    get_source_fingerprint_places, put_fingerprint_at, to_erased_indicator_id,
    DetectionFingerprintKind, DetectionFingerprintPlaces, DETECTION_FINGERPRINT_KINDS,
    ENRICHMENT_CONFIDENCE_ATTRIBUTE, ERASED_THREAT_INTEL_SEVERITY,
};
use crate::security_threats_waiting::unname_waiting_threats;
use chrono::{DateTime, Utc};
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::GRAY_500;
use ou_workers::execution::JobDeadline;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Most rows processed per kind in one run (`MAX_ROWS_PER_KIND`).
pub const MAX_ROWS_PER_KIND: i64 = 5000;
const MAX_FINGERPRINT_BATCHES: usize = 20;
const MAX_RISK_CO_ENTITIES: usize = 4;
const RULE_CONTRIBUTION_PREFIX: &str = "rule:";
const INDICATOR_CONFIDENCE_STATED: &str = ", confidence ";
const STIX_INDICATOR_STATED: &str = "STIX indicator: indicator--";
const EVENT_PLAYBOOK_RUN: &str = "PlaybookRun";
/// Playbook run statuses still waiting (`WAITING_RUN_STATUSES` in `SecurityUserErasureRecords.ts`,
/// matching `SecurityPlaybookRunStatus` stored wire values).
const RUN_STATUS_WAITING_FOR_APPROVAL: &str = "Waiting for Approval";
const RUN_STATUS_WAITING_FOR_ONEUPTIME_AI: &str = "Waiting for OneUptime AI";
const WAITING_RUN_STATUSES: [&str; 2] = [
    RUN_STATUS_WAITING_FOR_APPROVAL,
    RUN_STATUS_WAITING_FOR_ONEUPTIME_AI,
];

/// Why a waiting playbook run was cancelled on its case's feed (`RUN_CANCELLED_FOR_ERASURE_MARKDOWN`).
pub const RUN_CANCELLED_FOR_ERASURE_MARKDOWN: &str =
    "Cancelled: the person it would act on was erased from Security Events on request.";

/// Counts returned by [`unname_records`] (`SecurityUserErasureRecordCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SecurityUserErasureRecordCounts {
    /// Cases unnamed (themselves or via their detections).
    pub cases: u64,
    /// Proposals (AI actions + waiting playbook runs) withdrawn/cancelled.
    pub proposals: u64,
}

/// Result of [`unname_detections`] (`UnnamedDetections`).
#[derive(Debug, Clone, Default)]
pub struct UnnamedDetections {
    /// Cases whose detections changed.
    pub case_ids: Vec<Uuid>,
    /// Multi-valued correlation group values rewritten.
    pub group_values: Vec<ErasedName>,
    /// Cases containing a threat-intel match on the erased person.
    pub match_case_ids: Vec<Uuid>,
}

/// One fingerprint transition (`DetectionFingerprintChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionFingerprintChange {
    /// Detection rule or threat intel.
    pub kind: DetectionFingerprintKind,
    /// Old fingerprint (keyed or legacy).
    pub previous: String,
    /// New keyed fingerprint of the unnamed value.
    pub next: String,
}

/// Counts returned by [`rewrite_fingerprints`] (`RewrittenFingerprintCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RewrittenFingerprintCounts {
    /// `SecurityDetection` rows updated.
    pub detections: u64,
    /// `Alert` rows updated.
    pub alerts: u64,
    /// `Incident` rows updated.
    pub incidents: u64,
    /// `SecurityEntityRisk` rows updated.
    pub entity_risks: u64,
}

/// `getFingerprintChanges`: every old -> new fingerprint transition for `group_values`.
pub fn get_fingerprint_changes(
    encryption_secret: &str,
    project_id: Uuid,
    group_values: &[ErasedName],
) -> Vec<DetectionFingerprintChange> {
    let project_str = project_id.to_string();
    let mut changes: BTreeMap<(String, String), DetectionFingerprintChange> = BTreeMap::new();
    for val in group_values {
        if val.named.is_empty() || val.hashed.is_empty() || val.named == val.hashed {
            continue;
        }
        for kind in DETECTION_FINGERPRINT_KINDS {
            let next = detection_fingerprint(encryption_secret, &project_str, kind, &val.hashed);
            for previous in
                all_detection_fingerprints(encryption_secret, &project_str, kind, &val.named)
            {
                if previous != next {
                    changes.insert(
                        (kind.as_str().to_string(), previous.clone()),
                        DetectionFingerprintChange {
                            kind,
                            previous,
                            next: next.clone(),
                        },
                    );
                }
            }
        }
    }
    changes.into_values().collect()
}

/// `getEntityRiskFingerprintChanges`: `"entity-risk:<old>"` -> `"entity-risk:<new>"`.
pub fn get_entity_risk_fingerprint_changes(names: &[ErasedName]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for name in names {
        if name.named.is_empty() || name.hashed.is_empty() || name.named == name.hashed {
            continue;
        }
        let prev = entity_risk_fingerprint(&name.named);
        let next = entity_risk_fingerprint(&name.hashed);
        if prev != next {
            map.insert(prev, next);
        }
    }
    map
}

fn changes_by_previous(
    changes: &[DetectionFingerprintChange],
) -> HashMap<(&'static str, String), &DetectionFingerprintChange> {
    let mut map = HashMap::new();
    for change in changes {
        map.insert((change.kind.as_str(), change.previous.clone()), change);
    }
    map
}

fn rewrite_with_changes(
    text: Option<&str>,
    places_of: fn(Option<&str>) -> Option<DetectionFingerprintPlaces>,
    by_previous: &HashMap<(&'static str, String), &DetectionFingerprintChange>,
) -> Option<String> {
    let text = text?;
    let Some(places) = places_of(Some(text)) else {
        return Some(text.to_string());
    };
    match by_previous.get(&(places.source.as_str(), places.fingerprint.clone())) {
        Some(change) => Some(put_fingerprint_at(text, &places, &change.next)),
        None => Some(text.to_string()),
    }
}

fn rewrite_firing_keys(
    value: Option<&Value>,
    by_previous: &HashMap<(&'static str, String), &DetectionFingerprintChange>,
) -> Option<Vec<Value>> {
    let arr = value?.as_array()?;
    let mut changed = false;
    let mut rewritten = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(key) = item.as_str() {
            let next = rewrite_with_changes(Some(key), get_firing_key_places, by_previous)
                .unwrap_or_else(|| key.to_string());
            if next != key {
                changed = true;
            }
            rewritten.push(Value::String(next));
        } else {
            rewritten.push(item.clone());
        }
    }
    if !changed {
        return None;
    }
    let mut deduped = Vec::with_capacity(rewritten.len());
    let mut seen_strings = HashSet::new();
    for item in rewritten {
        if let Some(s) = item.as_str() {
            if seen_strings.insert(s.to_string()) {
                deduped.push(item);
            }
        } else {
            deduped.push(item);
        }
    }
    Some(deduped)
}

fn rewrite_contribution_firing_keys(
    value: Option<&Value>,
    by_previous: &HashMap<(&'static str, String), &DetectionFingerprintChange>,
) -> Option<Vec<Value>> {
    let arr = value?.as_array()?;
    let mut changed = false;
    let mut out = Vec::with_capacity(arr.len());
    for contrib in arr {
        if let Some(obj) = contrib.as_object() {
            if let Some(keys) = rewrite_firing_keys(obj.get("firingKeys"), by_previous) {
                changed = true;
                let mut next = obj.clone();
                next.insert("firingKeys".to_string(), Value::Array(keys));
                out.push(Value::Object(next));
                continue;
            }
        }
        out.push(contrib.clone());
    }
    changed.then_some(out)
}

fn rule_firing_fingerprints_of(contributions: Option<&Value>) -> Vec<String> {
    let Some(arr) = contributions.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for contrib in arr {
        let Some(obj) = contrib.as_object() else {
            continue;
        };
        if !obj
            .get("sourceKey")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with(RULE_CONTRIBUTION_PREFIX))
        {
            continue;
        }
        let Some(keys) = obj.get("firingKeys").and_then(Value::as_array) else {
            continue;
        };
        for key in keys {
            if let Some(places) = key.as_str().and_then(|s| get_firing_key_places(Some(s))) {
                if seen.insert(places.fingerprint.clone()) {
                    out.push(places.fingerprint);
                }
            }
        }
    }
    out
}

fn names_of(names: &[ErasedName]) -> Vec<String> {
    names.iter().map(|n| n.named.clone()).collect()
}

fn json_names_of(names: &[ErasedName]) -> Vec<String> {
    names
        .iter()
        .filter_map(|n| serde_json::to_string(&n.named).ok())
        .collect()
}

fn json_codes_of(names: &[ErasedName]) -> Vec<String> {
    let (codes, _) = get_description_name_texts(names);
    codes
        .into_iter()
        .filter_map(|code| {
            let quoted = serde_json::to_string(&code).ok()?;
            quoted
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .map(ToString::to_string)
        })
        .collect()
}

fn with_lower_cased_names(names: &[ErasedName]) -> Vec<ErasedName> {
    let mut by_named: BTreeMap<String, ErasedName> = BTreeMap::new();
    for name in names {
        by_named.insert(name.named.clone(), name.clone());
    }
    for name in names {
        let lower = name.named.trim().to_lowercase();
        if !lower.is_empty() && !by_named.contains_key(&lower) {
            by_named.insert(
                lower.clone(),
                ErasedName {
                    named: lower,
                    hashed: name.hashed.clone(),
                },
            );
        }
    }
    by_named.into_values().collect()
}

fn json_search_names_of(names: &[ErasedName]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for name in names {
        for cand in [name.named.as_str(), &name.named.trim().to_lowercase()] {
            if let Ok(encoded) = serde_json::to_string(cand) {
                if seen.insert(encoded.clone()) {
                    out.push(encoded);
                }
            }
        }
    }
    out
}

fn json_hashed_of(names: &[ErasedName]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for name in names {
        if let Ok(encoded) = serde_json::to_string(&name.hashed) {
            if seen.insert(encoded.clone()) {
                out.push(encoded);
            }
        }
    }
    out
}

fn hashed_codes_of(names: &[ErasedName]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for name in names {
        let code = as_description_code(&name.hashed);
        if seen.insert(code.clone()) {
            out.push(code);
        }
    }
    out
}

fn indicator_description_lines() -> Vec<String> {
    vec![
        format!("\n\n{THREAT_INTEL_STIX_INDICATOR_PREFIX}`indicator--"),
        format!("\n\n{THREAT_INTEL_INDICATOR_NAME_PREFIX}"),
        INDICATOR_CONFIDENCE_STATED.to_string(),
    ]
}

fn kept_indicator_texts() -> Vec<String> {
    vec![
        "\"indicator--".to_string(),
        format!("\"{ENRICHMENT_CONFIDENCE_ATTRIBUTE}\""),
    ]
}

fn playbook_cancelled_markdown(playbook_name: &str) -> String {
    FeedMarkdown::template(
        &["⏹️ Cancelled playbook **", "**."],
        &[MarkdownArg::Text(playbook_name)],
    )
    .into_string()
}

/// Full Postgres erasure pass (`SecurityUserErasureRecords.unnameRecords`).
pub async fn unname_records(
    pool: &PgPool,
    service: &PgService,
    encryption_secret: &str,
    project_id: Uuid,
    names: &[ErasedName],
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<SecurityUserErasureRecordCounts, String> {
    let valid_names: Vec<ErasedName> = names
        .iter()
        .filter(|n| !n.named.is_empty() && !n.hashed.is_empty() && n.named != n.hashed)
        .cloned()
        .collect();
    if valid_names.is_empty() {
        return Ok(SecurityUserErasureRecordCounts::default());
    }

    // First, so that none becomes a detection behind the detections' back.
    unname_waiting_threats(pool, project_id, &valid_names).await?;

    let mut case_ids: HashSet<Uuid> = HashSet::new();
    let detections = unname_detections(pool, encryption_secret, project_id, &valid_names).await?;
    for id in detections.case_ids {
        case_ids.insert(id);
    }

    for id in unname_cases(pool, encryption_secret, project_id, &valid_names).await? {
        case_ids.insert(id);
    }

    delete_case_step_checks(pool, project_id, &valid_names).await?;

    let _ =
        rederive_case_priorities(pool, service, project_id, &detections.match_case_ids, now).await;

    delete_entity_risk(pool, project_id, &valid_names).await?;

    let proposals = withdraw_ai_actions(pool, project_id, &valid_names, now)
        .await?
        .saturating_add(
            withdraw_playbook_runs(pool, service, project_id, &valid_names, now).await?,
        );

    let mut all_group_values = valid_names;
    all_group_values.extend(detections.group_values);
    let _ = rewrite_fingerprints(
        pool,
        service,
        encryption_secret,
        project_id,
        &all_group_values,
        now,
        deadline,
    )
    .await?;

    Ok(SecurityUserErasureRecordCounts {
        cases: case_ids.len() as u64,
        proposals,
    })
}

fn proven_correlation_value(
    encryption_secret: &str,
    project_id: Uuid,
    candidate: &str,
    fingerprint: &str,
    names: &[ErasedName],
) -> Option<ErasedName> {
    if !candidate.contains(GROUP_VALUE_PART_SEPARATOR) {
        return None;
    }
    let unnamed = unname_group_value(candidate, names);
    if unnamed.is_empty() || unnamed == candidate {
        return None;
    }
    let fps = all_detection_fingerprints(
        encryption_secret,
        &project_id.to_string(),
        DetectionFingerprintKind::DetectionRule,
        candidate,
    );
    fps.iter().any(|fp| fp == fingerprint).then(|| ErasedName {
        named: candidate.to_string(),
        hashed: unnamed,
    })
}

/// Discovers multi-valued correlation group values containing any erased name across
/// `SecurityDetection`, `Alert`, `Incident`, and `SecurityEntityRisk` (`findCorrelationValues`).
pub async fn find_correlation_values(
    pool: &PgPool,
    encryption_secret: &str,
    project_id: Uuid,
    names: &[ErasedName],
) -> Result<Vec<ErasedName>, String> {
    let valid_names: Vec<ErasedName> = names
        .iter()
        .filter(|n| !n.named.is_empty() && !n.hashed.is_empty() && n.named != n.hashed)
        .cloned()
        .collect();
    if valid_names.is_empty() {
        return Ok(Vec::new());
    }

    let mut values: BTreeMap<String, ErasedName> = BTreeMap::new();
    let det_rows = sqlx::query(
        r#"SELECT DISTINCT "groupValue"
           FROM "SecurityDetection"
           WHERE "projectId" = $1
             AND strpos(COALESCE("groupValue", ''), $3) > 0
             AND EXISTS (
               SELECT 1 FROM unnest($2::text[]) AS erased(name)
               WHERE strpos("groupValue", erased.name) > 0
             )
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(names_of(&valid_names))
    .bind(GROUP_VALUE_PART_SEPARATOR)
    .bind(MAX_ROWS_PER_KIND)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("findCorrelationValues detections: {e}"))?;

    for row in det_rows {
        let Some(value) = row
            .try_get::<Option<String>, _>("groupValue")
            .ok()
            .flatten()
        else {
            continue;
        };
        let unnamed = unname_group_value(&value, &valid_names);
        if !value.is_empty() && !unnamed.is_empty() && unnamed != value {
            values.insert(
                value.clone(),
                ErasedName {
                    named: value,
                    hashed: unnamed,
                },
            );
        }
    }

    for val in
        find_series_correlation_values(pool, encryption_secret, project_id, &valid_names).await?
    {
        values.insert(val.named.clone(), val);
    }

    let known: Vec<ErasedName> = values.values().cloned().collect();
    for val in
        find_risk_correlation_values(pool, encryption_secret, project_id, &valid_names, &known)
            .await?
    {
        values.insert(val.named.clone(), val);
    }

    Ok(values.into_values().collect())
}

async fn find_series_correlation_values(
    pool: &PgPool,
    encryption_secret: &str,
    project_id: Uuid,
    names: &[ErasedName],
) -> Result<Vec<ErasedName>, String> {
    let mut values: BTreeMap<String, ErasedName> = BTreeMap::new();
    let plain_names = names_of(names);
    for table in ["Alert", "Incident"] {
        let sql = format!(
            r#"SELECT "title", "seriesFingerprint"
               FROM "{table}"
               WHERE "projectId" = $1
                 AND split_part(COALESCE("seriesFingerprint", ''), ':', 1) = $2
                 AND split_part("seriesFingerprint", ':', 4) = ''
                 AND strpos(COALESCE("title", ''), $3) > 0
                 AND EXISTS (
                   SELECT 1 FROM unnest($4::text[]) AS erased(name)
                   WHERE strpos("title", erased.name) > 0
                 )
               LIMIT $5"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(DetectionFingerprintKind::DetectionRule.as_str())
            .bind(GROUP_VALUE_PART_SEPARATOR)
            .bind(&plain_names)
            .bind(MAX_ROWS_PER_KIND)
            .fetch_all(pool)
            .await
            .map_err(|e| format!("findSeriesCorrelationValues {table}: {e}"))?;

        for row in rows {
            let title = row
                .try_get::<Option<String>, _>("title")
                .ok()
                .flatten()
                .unwrap_or_default();
            let fp = row
                .try_get::<Option<String>, _>("seriesFingerprint")
                .ok()
                .flatten();
            let Some(places) = get_source_fingerprint_places(fp.as_deref()) else {
                continue;
            };
            if places.source != DetectionFingerprintKind::DetectionRule {
                continue;
            }
            for cand in get_title_value_candidates(&title) {
                if let Some(val) = proven_correlation_value(
                    encryption_secret,
                    project_id,
                    &cand,
                    &places.fingerprint,
                    names,
                ) {
                    values.insert(val.named.clone(), val);
                }
            }
        }
    }
    Ok(values.into_values().collect())
}

async fn find_risk_correlation_values(
    pool: &PgPool,
    encryption_secret: &str,
    project_id: Uuid,
    names: &[ErasedName],
    known: &[ErasedName],
) -> Result<Vec<ErasedName>, String> {
    let keys = get_erased_risk_keys(names);
    if keys.is_empty() {
        return Ok(Vec::new());
    }

    let own_rows = sqlx::query(
        r#"SELECT "_id", "contributions"
           FROM "SecurityEntityRisk"
           WHERE "projectId" = $1 AND "entityKey" = ANY($2::text[])
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&keys)
    .bind(MAX_ROWS_PER_KIND)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("findRiskCorrelationValues own: {e}"))?;

    let project_str = project_id.to_string();
    let mut explained = HashSet::new();
    for val in names.iter().chain(known.iter()) {
        for fp in all_detection_fingerprints(
            encryption_secret,
            &project_str,
            DetectionFingerprintKind::DetectionRule,
            &val.named,
        ) {
            explained.insert(fp);
        }
    }

    let mut unexplained = HashSet::new();
    for row in own_rows {
        let contributions: Option<Value> = row.try_get("contributions").ok().flatten();
        for fp in rule_firing_fingerprints_of(contributions.as_ref()) {
            if !explained.contains(&fp) {
                unexplained.insert(fp);
            }
        }
    }
    if unexplained.is_empty() {
        return Ok(Vec::new());
    }

    let unexplained_vec: Vec<String> = unexplained.iter().cloned().collect();
    let other_rows = sqlx::query(
        r#"SELECT "entityValue", "contributions"
           FROM "SecurityEntityRisk"
           WHERE "projectId" = $1
             AND NOT ("entityKey" = ANY($2::text[]))
             AND EXISTS (
               SELECT 1 FROM unnest($3::text[]) AS previous(fingerprint)
               WHERE strpos(COALESCE("contributions"::text, ''), ':' || previous.fingerprint || '"') > 0
             )
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(&keys)
    .bind(&unexplained_vec)
    .bind(MAX_ROWS_PER_KIND)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("findRiskCorrelationValues others: {e}"))?;

    let mut entities_of: HashMap<String, Vec<String>> = HashMap::new();
    for row in other_rows {
        let entity = row
            .try_get::<Option<String>, _>("entityValue")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if entity.is_empty() {
            continue;
        }
        let contributions: Option<Value> = row.try_get("contributions").ok().flatten();
        for fp in rule_firing_fingerprints_of(contributions.as_ref()) {
            if unexplained.contains(&fp) {
                let entry = entities_of.entry(fp).or_default();
                if !entry.contains(&entity) {
                    entry.push(entity.clone());
                }
            }
        }
    }

    let mut values: BTreeMap<String, ErasedName> = BTreeMap::new();
    for (fp, entities) in entities_of {
        let co: Vec<String> = entities.into_iter().take(MAX_RISK_CO_ENTITIES).collect();
        for name in names {
            for cand in get_group_value_candidates(&name.named, &co, MAX_GROUP_VALUE_PARTS) {
                if let Some(val) =
                    proven_correlation_value(encryption_secret, project_id, &cand, &fp, names)
                {
                    values.insert(val.named.clone(), val);
                }
            }
        }
    }
    Ok(values.into_values().collect())
}

/// Rewrites `SecurityDetection` rows naming any erased user (`unnameDetections`).
pub async fn unname_detections(
    pool: &PgPool,
    encryption_secret: &str,
    project_id: Uuid,
    names: &[ErasedName],
) -> Result<UnnamedDetections, String> {
    let (desc_codes, desc_texts) = get_description_name_texts(names);
    let rows = sqlx::query(
        r#"SELECT "_id", "securityCaseId", "title", "description", "groupValue",
                  "entities", "matchedEvents", "severity"
           FROM "SecurityDetection"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND (
               "groupValue" = ANY($2::text[])
               OR EXISTS (SELECT 1 FROM unnest($2::text[]) AS erased(name) WHERE strpos(COALESCE("title", ''), erased.name) > 0)
               OR EXISTS (SELECT 1 FROM unnest($3::text[]) AS erased(name) WHERE strpos(COALESCE("entities"::text, ''), erased.name) > 0 OR strpos(COALESCE("matchedEvents"::text, ''), erased.name) > 0)
               OR EXISTS (SELECT 1 FROM unnest($4::text[]) AS erased(name) WHERE strpos(COALESCE("description", ''), erased.name) > 0)
               OR (strpos(COALESCE("description", ''), $6) > 0 AND EXISTS (SELECT 1 FROM unnest($5::text[]) AS erased(name) WHERE strpos("description", erased.name) > 0))
               OR (
                 EXISTS (SELECT 1 FROM unnest($7::text[]) AS line(text) WHERE strpos(COALESCE("description", ''), line.text) > 0)
                 AND EXISTS (SELECT 1 FROM unnest($8::text[]) AS hashed(code) WHERE strpos(COALESCE("description", ''), hashed.code) > 0)
               )
               OR (
                 EXISTS (SELECT 1 FROM unnest($10::text[]) AS kept(text) WHERE strpos(COALESCE("matchedEvents"::text, ''), kept.text) > 0)
                 AND EXISTS (SELECT 1 FROM unnest($9::text[]) AS hashed(value) WHERE strpos("matchedEvents"::text, hashed.value) > 0)
               )
             )
           LIMIT $11"#,
    )
    .bind(project_id)
    .bind(names_of(names))
    .bind(json_search_names_of(names))
    .bind(&desc_codes)
    .bind(&desc_texts)
    .bind(CORRELATION_SENTENCE_PREFIX)
    .bind(indicator_description_lines())
    .bind(hashed_codes_of(names))
    .bind(json_hashed_of(names))
    .bind(kept_indicator_texts())
    .bind(MAX_ROWS_PER_KIND)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("unnameDetections query: {e}"))?;

    let project_str = project_id.to_string();
    let erased_id_of = |v: &str| erased_indicator_id_of(encryption_secret, &project_str, v);

    let mut case_ids = Vec::new();
    let mut match_case_ids: HashSet<Uuid> = HashSet::new();
    let mut group_values: BTreeMap<(String, String), ErasedName> = BTreeMap::new();

    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let security_case_id: Option<Uuid> = row.try_get("securityCaseId").ok().flatten();
        let orig_title: Option<String> = row.try_get("title").ok().flatten();
        let orig_desc: Option<String> = row.try_get("description").ok().flatten();
        let orig_gv: Option<String> = row.try_get("groupValue").ok().flatten();
        let orig_entities: Option<Value> = row.try_get("entities").ok().flatten();
        let orig_matched: Option<Value> = row.try_get("matchedEvents").ok().flatten();
        let orig_severity: Option<String> = row.try_get("severity").ok().flatten();

        let is_match = orig_desc
            .as_deref()
            .is_some_and(|d| is_threat_intel_match_of(d, names));
        if is_match {
            if let Some(cid) = security_case_id {
                match_case_ids.insert(cid);
            }
        }

        let next_title = orig_title.as_deref().map(|t| unname_title(t, names));
        let next_desc = orig_desc.as_deref().map(|d| {
            let step1 = unname_description(d, names);
            unname_threat_intel_description(&step1, names, erased_id_of)
        });
        let next_gv = orig_gv.as_deref().map(|gv| unname_group_value(gv, names));

        if let (Some(orig), Some(next)) = (orig_gv.as_deref(), next_gv.as_deref()) {
            if next != orig && orig.contains(GROUP_VALUE_PART_SEPARATOR) {
                group_values.insert(
                    (orig.to_string(), next.to_string()),
                    ErasedName {
                        named: orig.to_string(),
                        hashed: next.to_string(),
                    },
                );
            }
        }

        let (next_entities, entities_changed) = match &orig_entities {
            Some(v) => {
                let (next, ch) = unname_json(v, names);
                (Some(next), ch)
            }
            None => (None, false),
        };
        let (next_matched, matched_changed) = match &orig_matched {
            Some(v) => {
                let (step1, ch1) = unname_json(v, names);
                let (step2, ch2) = unname_kept_event_stamps(&step1, names, erased_id_of);
                (Some(step2), ch1 || ch2)
            }
            None => (None, false),
        };
        let next_severity =
            if is_match && orig_severity.as_deref() != Some(ERASED_THREAT_INTEL_SEVERITY) {
                Some(ERASED_THREAT_INTEL_SEVERITY.to_string())
            } else {
                orig_severity.clone()
            };

        let title_changed = next_title != orig_title;
        let desc_changed = next_desc != orig_desc;
        let gv_changed = next_gv != orig_gv;
        let sev_changed = next_severity != orig_severity;

        if !title_changed
            && !desc_changed
            && !gv_changed
            && !entities_changed
            && !matched_changed
            && !sev_changed
        {
            continue;
        }

        sqlx::query(
            r#"UPDATE "SecurityDetection"
               SET "title" = $3,
                   "description" = $4,
                   "groupValue" = $5,
                   "entities" = $6,
                   "matchedEvents" = $7,
                   "severity" = $8,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&next_title)
        .bind(&next_desc)
        .bind(&next_gv)
        .bind(&next_entities)
        .bind(&next_matched)
        .bind(&next_severity)
        .execute(pool)
        .await
        .map_err(|e| format!("unnameDetections update {id}: {e}"))?;

        if let Some(cid) = security_case_id {
            case_ids.push(cid);
        }
    }

    Ok(UnnamedDetections {
        case_ids,
        group_values: group_values.into_values().collect(),
        match_case_ids: match_case_ids.into_iter().collect(),
    })
}

/// Rewrites `SecurityCase` rows directly with SQL (`unnameCases`).
pub async fn unname_cases(
    pool: &PgPool,
    encryption_secret: &str,
    project_id: Uuid,
    names: &[ErasedName],
) -> Result<Vec<Uuid>, String> {
    let keys_about_names: Vec<String> = names
        .iter()
        .map(|n| entity_case_grouping_key(&n.named))
        .collect();
    let (desc_codes, desc_texts) = get_description_name_texts(names);

    let rows = sqlx::query(
        r#"SELECT "_id", "title", "description", "entities", "groupingKey"
           FROM "SecurityCase"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND (
               "groupingKey" = ANY($4::text[])
               OR EXISTS (SELECT 1 FROM unnest($2::text[]) AS erased(name) WHERE strpos(COALESCE("title", ''), erased.name) > 0)
               OR EXISTS (SELECT 1 FROM unnest($3::text[]) AS erased(name) WHERE strpos(COALESCE("entities"::text, ''), erased.name) > 0)
               OR EXISTS (SELECT 1 FROM unnest($5::text[]) AS erased(name) WHERE strpos(COALESCE("description", ''), erased.name) > 0)
               OR (strpos(COALESCE("description", ''), $7) > 0 AND EXISTS (SELECT 1 FROM unnest($6::text[]) AS erased(name) WHERE strpos("description", erased.name) > 0))
               OR (
                 EXISTS (SELECT 1 FROM unnest($8::text[]) AS line(text) WHERE strpos(COALESCE("description", ''), line.text) > 0)
                 AND EXISTS (SELECT 1 FROM unnest($9::text[]) AS hashed(code) WHERE strpos(COALESCE("description", ''), hashed.code) > 0)
               )
             )
           LIMIT $10"#,
    )
    .bind(project_id)
    .bind(names_of(names))
    .bind(json_names_of(names))
    .bind(&keys_about_names)
    .bind(&desc_codes)
    .bind(&desc_texts)
    .bind(CORRELATION_SENTENCE_PREFIX)
    .bind(indicator_description_lines())
    .bind(hashed_codes_of(names))
    .bind(MAX_ROWS_PER_KIND)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("unnameCases query: {e}"))?;

    let project_str = project_id.to_string();
    let erased_id_of = |v: &str| erased_indicator_id_of(encryption_secret, &project_str, v);
    let mut changed_ids = Vec::new();

    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let orig_title: Option<String> = row.try_get("title").ok().flatten();
        let orig_desc: Option<String> = row.try_get("description").ok().flatten();
        let orig_entities: Option<Value> = row.try_get("entities").ok().flatten();
        let orig_gk: Option<String> = row.try_get("groupingKey").ok().flatten();

        let next_title = orig_title.as_deref().map(|t| unname_title(t, names));
        let next_desc = orig_desc.as_deref().map(|d| {
            let step1 = unname_description(d, names);
            unname_threat_intel_description(&step1, names, erased_id_of)
        });
        let (next_entities, entities_changed) = match &orig_entities {
            Some(v) => {
                let (next, ch) = unname_json(v, names);
                (Some(next), ch)
            }
            None => (None, false),
        };
        let next_gk = orig_gk.as_deref().map(|k| unname_grouping_key(k, names));

        if next_title == orig_title
            && next_desc == orig_desc
            && !entities_changed
            && next_gk == orig_gk
        {
            continue;
        }

        let mut tx = pool
            .begin()
            .await
            .map_err(|e| format!("unnameCases tx begin {id}: {e}"))?;

        sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "title" = $3,
                   "entities" = $4,
                   "groupingKey" = $5,
                   "description" = $6,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&next_title)
        .bind(&next_entities)
        .bind(&next_gk)
        .bind(&next_desc)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("unnameCases update {id}: {e}"))?;

        sqlx::query(
            r#"DELETE FROM "SecurityCaseStepCheck"
               WHERE "projectId" = $1
                 AND "securityCaseId" = $2
                 AND (
                   EXISTS (
                     SELECT 1 FROM unnest($3::text[]) AS erased(name)
                     WHERE strpos(lower(COALESCE("stepKey", '')), lower(erased.name)) > 0
                        OR strpos(lower(COALESCE("evidence"::text, '')), lower(erased.name)) > 0
                   )
                   OR EXISTS (
                     SELECT 1 FROM unnest($4::text[]) AS erased(name)
                     WHERE strpos(lower(COALESCE("evidence"::text, '')), lower(erased.name)) > 0
                   )
                 )"#,
        )
        .bind(project_id)
        .bind(id)
        .bind(names_of(names))
        .bind(json_names_of(names))
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("unnameCases delete step checks {id}: {e}"))?;

        tx.commit()
            .await
            .map_err(|e| format!("unnameCases tx commit {id}: {e}"))?;

        changed_ids.push(id);
    }

    Ok(changed_ids)
}

/// Deletes any remaining `SecurityCaseStepCheck` rows in `project_id` whose `stepKey` or
/// `evidence` still names an erased person (including cases already rewritten in an earlier
/// pass), so the next check pass re-checks the step under the token.
pub async fn delete_case_step_checks(
    pool: &PgPool,
    project_id: Uuid,
    names: &[ErasedName],
) -> Result<u64, String> {
    let raw_names = names_of(names);
    if raw_names.is_empty() {
        return Ok(0);
    }
    let result = sqlx::query(
        r#"DELETE FROM "SecurityCaseStepCheck"
           WHERE "projectId" = $1
             AND (
               EXISTS (
                 SELECT 1 FROM unnest($2::text[]) AS erased(name)
                 WHERE strpos(lower(COALESCE("stepKey", '')), lower(erased.name)) > 0
                    OR strpos(lower(COALESCE("evidence"::text, '')), lower(erased.name)) > 0
               )
               OR EXISTS (
                 SELECT 1 FROM unnest($3::text[]) AS erased(name)
                 WHERE strpos(lower(COALESCE("evidence"::text, '')), lower(erased.name)) > 0
               )
             )"#,
    )
    .bind(project_id)
    .bind(&raw_names)
    .bind(json_names_of(names))
    .execute(pool)
    .await
    .map_err(|e| format!("deleteCaseStepChecks: {e}"))?;
    Ok(result.rows_affected())
}

/// Deletes the erased user's `SecurityEntityRisk` rows directly (`deleteEntityRisk`).
pub async fn delete_entity_risk(
    pool: &PgPool,
    project_id: Uuid,
    names: &[ErasedName],
) -> Result<(), String> {
    let keys = get_erased_risk_keys(names);
    if keys.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"DELETE FROM "SecurityEntityRisk"
           WHERE "projectId" = $1 AND "entityKey" = ANY($2::text[])"#,
    )
    .bind(project_id)
    .bind(&keys)
    .execute(pool)
    .await
    .map_err(|e| format!("deleteEntityRisk: {e}"))?;
    Ok(())
}

/// Un-names `SecurityCaseAiAction` rows and withdraws any `Asked` action (`withdrawAiActions`).
pub async fn withdraw_ai_actions(
    pool: &PgPool,
    project_id: Uuid,
    names: &[ErasedName],
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "status", "target", "evidence"
           FROM "SecurityCaseAiAction"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND (
               "target" = ANY($2::text[])
               OR EXISTS (
                 SELECT 1 FROM unnest($3::text[]) AS erased(name)
                 WHERE strpos(COALESCE("evidence"::text, ''), erased.name) > 0
               )
             )
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(names_of(names))
    .bind(json_names_of(names))
    .bind(MAX_ROWS_PER_KIND)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("withdrawAiActions query: {e}"))?;

    let mut withdrawn = 0u64;
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let status: Option<String> = row.try_get("status").ok().flatten();
        let orig_target: Option<String> = row.try_get("target").ok().flatten();
        let orig_evidence: Option<Value> = row.try_get("evidence").ok().flatten();

        let next_target = orig_target.as_deref().map(|t| unname_value(t, names));
        let (next_evidence, evidence_changed) = match &orig_evidence {
            Some(v) => {
                let (next, ch) = unname_json(v, names);
                (Some(next), ch)
            }
            None => (None, false),
        };
        let target_changed = next_target != orig_target;

        if status.as_deref() == Some("Asked") {
            let claimed = sqlx::query(
                r#"UPDATE "SecurityCaseAiAction"
                   SET "target" = $3,
                       "evidence" = $4,
                       "status" = 'Left',
                       "reason" = 'PersonErased',
                       "decidedAt" = $5,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "projectId" = $2 AND "status" = 'Asked'
                   RETURNING "_id""#,
            )
            .bind(id)
            .bind(project_id)
            .bind(&next_target)
            .bind(&next_evidence)
            .bind(now)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("withdrawAiActions CAS {id}: {e}"))?;
            if claimed.is_some() {
                withdrawn = withdrawn.saturating_add(1);
                continue;
            }
        }

        if !target_changed && !evidence_changed {
            continue;
        }

        sqlx::query(
            r#"UPDATE "SecurityCaseAiAction"
               SET "target" = $3,
                   "evidence" = $4,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&next_target)
        .bind(&next_evidence)
        .execute(pool)
        .await
        .map_err(|e| format!("withdrawAiActions update {id}: {e}"))?;
    }

    Ok(withdrawn)
}

/// Un-names `SecurityPlaybookRun.stepResults` and cancels any waiting run (`withdrawPlaybookRuns`).
pub async fn withdraw_playbook_runs(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    names: &[ErasedName],
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let names = with_lower_cased_names(names);
    let mut needles = json_names_of(&names);
    needles.extend(json_codes_of(&names));

    let rows = sqlx::query(
        r#"SELECT "_id", "status", "stepResults", "securityCaseId", "playbookName"
           FROM "SecurityPlaybookRun"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND EXISTS (
               SELECT 1 FROM unnest($2::text[]) AS erased(name)
               WHERE strpos(COALESCE("stepResults"::text, ''), erased.name) > 0
             )
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&needles)
    .bind(MAX_ROWS_PER_KIND)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("withdrawPlaybookRuns query: {e}"))?;

    let mut cancelled = 0u64;
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let status: Option<String> = row.try_get("status").ok().flatten();
        let orig_results: Option<Value> = row.try_get("stepResults").ok().flatten();
        let security_case_id: Option<Uuid> = row.try_get("securityCaseId").ok().flatten();
        let playbook_name: String = row
            .try_get::<Option<String>, _>("playbookName")
            .ok()
            .flatten()
            .unwrap_or_default();

        let Some(orig_val) = orig_results else {
            continue;
        };
        let (next_val, changed) = unname_json_markdown(&orig_val, &names);
        if !changed {
            continue;
        }

        sqlx::query(
            r#"UPDATE "SecurityPlaybookRun"
               SET "stepResults" = $3,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&next_val)
        .execute(pool)
        .await
        .map_err(|e| format!("withdrawPlaybookRuns update {id}: {e}"))?;

        let Some(status_str) = status.as_deref() else {
            continue;
        };
        if !WAITING_RUN_STATUSES.contains(&status_str) {
            continue;
        }

        let claimed = sqlx::query(
            r#"UPDATE "SecurityPlaybookRun"
               SET "status" = 'Cancelled',
                   "completedAt" = $4,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2 AND "status" = $3
               RETURNING "_id""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(status_str)
        .bind(now)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("withdrawPlaybookRuns CAS {id}: {e}"))?;

        if claimed.is_none() {
            continue;
        }
        cancelled = cancelled.saturating_add(1);

        if let Some(case_id) = security_case_id {
            let project_str = project_id.to_string();
            let case_str = case_id.to_string();
            let md = playbook_cancelled_markdown(&playbook_name);
            create_security_case_feed_item(
                service,
                &SecurityCaseFeedItem {
                    project_id: &project_str,
                    security_case_id: &case_str,
                    feed_info_in_markdown: &md,
                    event_type: EVENT_PLAYBOOK_RUN,
                    more_information_in_markdown: Some(RUN_CANCELLED_FOR_ERASURE_MARKDOWN),
                    display_color: Some(GRAY_500),
                    user_id: None,
                    posted_at: Some(now),
                },
            )
            .await;
        }
    }

    Ok(cancelled)
}

/// Rewrites fingerprints across `SecurityDetection`, `Alert`, `Incident`, and
/// `SecurityEntityRisk`, and cuts STIX indicators + confidence out of threat-intel `Alert` /
/// `Incident` records and their feeds (`rewriteFingerprints`).
pub async fn rewrite_fingerprints(
    pool: &PgPool,
    service: &PgService,
    encryption_secret: &str,
    project_id: Uuid,
    group_values: &[ErasedName],
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<RewrittenFingerprintCounts, String> {
    let changes = get_fingerprint_changes(encryption_secret, project_id, group_values);
    let entity_risk_changes = get_entity_risk_fingerprint_changes(group_values);
    if changes.is_empty() && entity_risk_changes.is_empty() {
        return Ok(RewrittenFingerprintCounts::default());
    }

    let detections =
        rewrite_detection_fingerprints(pool, project_id, &changes, &entity_risk_changes, deadline)
            .await?;
    let alerts = rewrite_series_fingerprints(pool, project_id, "Alert", &changes).await?;
    let incidents = rewrite_series_fingerprints(pool, project_id, "Incident", &changes).await?;

    for kind in [SecurityRecordKind::Alert, SecurityRecordKind::Incident] {
        let _ = cut_indicator_from_series(pool, service, project_id, kind, &changes, now, deadline)
            .await?;
    }

    let entity_risks =
        rewrite_entity_risk_firing_keys(pool, project_id, &changes, deadline).await?;

    Ok(RewrittenFingerprintCounts {
        detections,
        alerts,
        incidents,
        entity_risks,
    })
}

async fn rewrite_detection_fingerprints(
    pool: &PgPool,
    project_id: Uuid,
    changes: &[DetectionFingerprintChange],
    entity_risk_changes: &HashMap<String, String>,
    deadline: &JobDeadline,
) -> Result<u64, String> {
    let by_previous = changes_by_previous(changes);
    let previous: Vec<String> = {
        let mut s = HashSet::new();
        changes
            .iter()
            .filter(|c| s.insert(c.previous.clone()))
            .map(|c| c.previous.clone())
            .collect()
    };
    let entity_risk_previous: Vec<String> = entity_risk_changes.keys().cloned().collect();
    let mut seen: Vec<Uuid> = Vec::new();
    let mut rewritten = 0u64;

    for _ in 0..MAX_FINGERPRINT_BATCHES {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "fingerprint", "eventUid", "recentFiringKeys"
               FROM "SecurityDetection"
               WHERE "projectId" = $1
                 AND NOT ("_id" = ANY($4::uuid[]))
                 AND (
                   split_part(COALESCE("fingerprint", ''), ':', 3) = ANY($2::text[])
                   OR split_part(COALESCE("eventUid", ''), ':', 5) = ANY($2::text[])
                   OR EXISTS (
                     SELECT 1 FROM unnest($2::text[]) AS previous(fingerprint)
                     WHERE strpos(COALESCE("recentFiringKeys"::text, ''), ':' || previous.fingerprint || '"') > 0
                   )
                   OR "fingerprint" = ANY($3::text[])
                 )
               LIMIT $5"#,
        )
        .bind(project_id)
        .bind(&previous)
        .bind(&entity_risk_previous)
        .bind(&seen)
        .bind(MAX_ROWS_PER_KIND)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("rewriteDetectionFingerprints query: {e}"))?;

        let count = rows.len() as i64;
        for row in rows {
            let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            seen.push(id);
            let orig_fp: Option<String> = row.try_get("fingerprint").ok().flatten();
            let orig_uid: Option<String> = row.try_get("eventUid").ok().flatten();
            let orig_keys: Option<Value> = row.try_get("recentFiringKeys").ok().flatten();

            let next_fp = orig_fp
                .as_deref()
                .and_then(|fp| entity_risk_changes.get(fp).cloned())
                .or_else(|| {
                    rewrite_with_changes(
                        orig_fp.as_deref(),
                        get_source_fingerprint_places,
                        &by_previous,
                    )
                });
            let next_uid =
                rewrite_with_changes(orig_uid.as_deref(), get_finding_uid_places, &by_previous);
            let next_keys = rewrite_firing_keys(orig_keys.as_ref(), &by_previous).map(Value::Array);

            if next_fp == orig_fp && next_uid == orig_uid && next_keys.is_none() {
                continue;
            }
            let write_keys = next_keys.as_ref().or(orig_keys.as_ref());
            let res = sqlx::query(
                r#"UPDATE "SecurityDetection"
                   SET "fingerprint" = $3,
                       "eventUid" = $4,
                       "recentFiringKeys" = $5,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "projectId" = $2
                     AND "fingerprint" IS NOT DISTINCT FROM $6
                     AND "eventUid" IS NOT DISTINCT FROM $7
                     AND "recentFiringKeys" IS NOT DISTINCT FROM $8
                   RETURNING "_id""#,
            )
            .bind(id)
            .bind(project_id)
            .bind(&next_fp)
            .bind(&next_uid)
            .bind(write_keys)
            .bind(&orig_fp)
            .bind(&orig_uid)
            .bind(&orig_keys)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("rewriteDetectionFingerprints update {id}: {e}"))?;

            if res.is_some() {
                rewritten = rewritten.saturating_add(1);
            }
        }

        if count < MAX_ROWS_PER_KIND {
            break;
        }
    }

    Ok(rewritten)
}

async fn rewrite_series_fingerprints(
    pool: &PgPool,
    project_id: Uuid,
    table: &str,
    changes: &[DetectionFingerprintChange],
) -> Result<u64, String> {
    if changes.is_empty() {
        return Ok(0);
    }
    let kinds: Vec<String> = changes
        .iter()
        .map(|c| c.kind.as_str().to_string())
        .collect();
    let prevs: Vec<String> = changes.iter().map(|c| c.previous.clone()).collect();
    let nexts: Vec<String> = changes.iter().map(|c| c.next.clone()).collect();

    let sql = format!(
        r#"UPDATE "{table}" AS record
           SET "seriesFingerprint" = split_part(record."seriesFingerprint", ':', 1)
                                     || ':' || split_part(record."seriesFingerprint", ':', 2)
                                     || ':' || change.next
           FROM unnest($2::text[], $3::text[], $4::text[]) AS change(kind, previous, next)
           WHERE record."projectId" = $1
             AND split_part(record."seriesFingerprint", ':', 1) = change.kind
             AND split_part(record."seriesFingerprint", ':', 2) <> ''
             AND split_part(record."seriesFingerprint", ':', 3) = change.previous
             AND split_part(record."seriesFingerprint", ':', 4) = ''"#
    );
    let res = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(&kinds)
        .bind(&prevs)
        .bind(&nexts)
        .execute(pool)
        .await
        .map_err(|e| format!("rewriteSeriesFingerprints {table}: {e}"))?;
    Ok(res.rows_affected())
}

async fn cut_indicator_from_series(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    kind: SecurityRecordKind,
    changes: &[DetectionFingerprintChange],
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<u64, String> {
    let mut next_of: HashMap<String, String> = HashMap::new();
    for change in changes {
        if change.kind == DetectionFingerprintKind::ThreatIntel {
            next_of.insert(change.previous.clone(), change.next.clone());
            next_of.insert(change.next.clone(), change.next.clone());
        }
    }
    if next_of.is_empty() {
        return Ok(0);
    }

    let (table, feed_table, feed_id_col) = match kind {
        SecurityRecordKind::Alert => ("Alert", "AlertFeed", "alertId"),
        SecurityRecordKind::Incident => ("Incident", "IncidentFeed", "incidentId"),
    };
    let fp_keys: Vec<String> = next_of.keys().cloned().collect();
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut cut = 0u64;

    for _ in 0..MAX_FINGERPRINT_BATCHES {
        if deadline.has_passed() {
            break;
        }
        let read_sql = format!(
            r#"SELECT "_id", "description", "seriesFingerprint"
               FROM "{table}"
               WHERE "projectId" = $1
                 AND split_part(COALESCE("seriesFingerprint", ''), ':', 1) = $2
                 AND split_part("seriesFingerprint", ':', 3) = ANY($3::text[])
                 AND split_part("seriesFingerprint", ':', 4) = ''
                 AND (
                   strpos(COALESCE("description", ''), $4) > 0
                   OR strpos(COALESCE("description", ''), $5) > 0
                 )
               LIMIT $6"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(read_sql))
            .bind(project_id)
            .bind(DetectionFingerprintKind::ThreatIntel.as_str())
            .bind(&fp_keys)
            .bind(STIX_INDICATOR_STATED)
            .bind(INDICATOR_CONFIDENCE_STATED)
            .bind(MAX_ROWS_PER_KIND)
            .fetch_all(pool)
            .await
            .map_err(|e| format!("cutIndicatorFromSeries {table}: {e}"))?;

        let row_count = rows.len() as i64;
        let mut fresh = 0usize;
        for row in rows {
            let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            fresh += 1;

            let orig_desc: Option<String> = row.try_get("description").ok().flatten();
            let series_fp: String = row
                .try_get::<Option<String>, _>("seriesFingerprint")
                .ok()
                .flatten()
                .unwrap_or_default();
            let parts: Vec<&str> = series_fp.split(':').collect();
            let Some(next_fp) = parts.get(2).and_then(|fp| next_of.get(*fp)) else {
                continue;
            };
            let feed_id = parts.get(1).and_then(|s| Uuid::parse_str(s).ok());

            let _ = rederive_series_severity(
                pool,
                service,
                project_id,
                kind,
                &MatchSeriesRecord {
                    id,
                    feed_id,
                    description: orig_desc.clone(),
                },
                now,
            )
            .await;

            let erased_id = to_erased_indicator_id(next_fp);
            let stix_id = orig_desc.as_deref().and_then(get_stix_indicator_id_of);
            let next_desc = orig_desc.as_deref().map(|d| {
                let step1 = match stix_id.as_deref() {
                    Some(stix) => with_erased_stix_indicator(d, stix, &erased_id),
                    None => d.to_string(),
                };
                without_indicator_confidence(&step1)
            });

            let mut replacements: Vec<(String, String)> = orig_desc
                .as_deref()
                .map(|d| {
                    get_indicator_confidence_texts(d)
                        .into_iter()
                        .map(|stated| {
                            let stripped = without_indicator_confidence(&stated);
                            (stated, stripped)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Some(stix) = &stix_id {
                replacements.insert(
                    0,
                    (
                        format!("{THREAT_INTEL_STIX_INDICATOR_PREFIX}{stix}"),
                        format!("{THREAT_INTEL_STIX_INDICATOR_PREFIX}{erased_id}"),
                    ),
                );
            }

            let feed_sql = format!(
                r#"UPDATE "{feed_table}"
                   SET "feedInfoInMarkdown" = replace("feedInfoInMarkdown", $3, $4)
                   WHERE "projectId" = $1 AND "{feed_id_col}" = $2
                     AND strpos(COALESCE("feedInfoInMarkdown", ''), $3) > 0"#
            );
            for (stated, stripped) in replacements {
                sqlx::query(sqlx::AssertSqlSafe(feed_sql.as_str()))
                    .bind(project_id)
                    .bind(id)
                    .bind(&stated)
                    .bind(&stripped)
                    .execute(pool)
                    .await
                    .map_err(|e| format!("cutIndicatorFromSeries {feed_table}: {e}"))?;
            }

            if next_desc == orig_desc {
                continue;
            }
            let desc_sql = format!(
                r#"UPDATE "{table}"
                   SET "description" = $3
                   WHERE "_id" = $1 AND "projectId" = $2 AND "description" IS NOT DISTINCT FROM $4
                   RETURNING "_id""#
            );
            let written = sqlx::query(sqlx::AssertSqlSafe(desc_sql))
                .bind(id)
                .bind(project_id)
                .bind(&next_desc)
                .bind(&orig_desc)
                .fetch_optional(pool)
                .await
                .map_err(|e| format!("cutIndicatorFromSeries update {table} {id}: {e}"))?;
            if written.is_some() {
                cut = cut.saturating_add(1);
            }
        }

        if row_count < MAX_ROWS_PER_KIND || fresh == 0 {
            break;
        }
    }

    Ok(cut)
}

async fn rewrite_entity_risk_firing_keys(
    pool: &PgPool,
    project_id: Uuid,
    changes: &[DetectionFingerprintChange],
    deadline: &JobDeadline,
) -> Result<u64, String> {
    let rule_changes: Vec<DetectionFingerprintChange> = changes
        .iter()
        .filter(|c| c.kind == DetectionFingerprintKind::DetectionRule)
        .cloned()
        .collect();
    let by_previous = changes_by_previous(&rule_changes);
    let previous: Vec<String> = {
        let mut s = HashSet::new();
        rule_changes
            .iter()
            .filter(|c| s.insert(c.previous.clone()))
            .map(|c| c.previous.clone())
            .collect()
    };
    if previous.is_empty() {
        return Ok(0);
    }

    let mut seen: Vec<Uuid> = Vec::new();
    let mut rewritten = 0u64;

    for _ in 0..MAX_FINGERPRINT_BATCHES {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "contributions"
               FROM "SecurityEntityRisk"
               WHERE "projectId" = $1
                 AND NOT ("_id" = ANY($3::uuid[]))
                 AND EXISTS (
                   SELECT 1 FROM unnest($2::text[]) AS previous(fingerprint)
                   WHERE strpos(COALESCE("contributions"::text, ''), ':' || previous.fingerprint || '"') > 0
                 )
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(&previous)
        .bind(&seen)
        .bind(MAX_ROWS_PER_KIND)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("rewriteEntityRiskFiringKeys query: {e}"))?;

        let count = rows.len() as i64;
        for row in rows {
            let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            seen.push(id);
            let orig_contribs: Option<Value> = row.try_get("contributions").ok().flatten();
            let Some(next_contribs) =
                rewrite_contribution_firing_keys(orig_contribs.as_ref(), &by_previous)
                    .map(Value::Array)
            else {
                continue;
            };

            let res = sqlx::query(
                r#"UPDATE "SecurityEntityRisk"
                   SET "contributions" = $3,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "projectId" = $2
                     AND "contributions" IS NOT DISTINCT FROM $4
                   RETURNING "_id""#,
            )
            .bind(id)
            .bind(project_id)
            .bind(&next_contribs)
            .bind(&orig_contribs)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("rewriteEntityRiskFiringKeys update {id}: {e}"))?;

            if res.is_some() {
                rewritten = rewritten.saturating_add(1);
            }
        }

        if count < MAX_ROWS_PER_KIND {
            break;
        }
    }

    Ok(rewritten)
}
