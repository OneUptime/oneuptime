//! Tuning the scans from the team's decisions (Node's
//! `Types/DataSecurity/DataSecurityScanTuning.ts`,
//! `Server/Utils/AI/DataSecurity/DataSecurityScanTuning.ts`, and
//! `Actions/ScanTuningActions.ts` at `9d77202ce4e`).
//!
//! Runs under `DataSecurity:TuneScans` (pure code, no LLM call) when both project AI switches are
//! on. Always proposes with `ChangesWhatScansLookFor` (never runs without asking).

use super::decision::DecisionReason;
use super::engine::read_switches;
use super::owners::actions::{ChangeMade, Maker};
use super::owners::writes::holds_any_of;
use super::plan::{
    without_asking_verdict, Autonomy, ChangeFacts, ChangeSafety, ProposalKind,
    WithoutAskingVerdict, WorkDecision,
};
use super::proposals::{propose, PlannedChange, Proposal};
use crate::data_observability::data_type_catalog::DATA_TYPE_CATALOG;
use crate::data_security::kinds::{kind as store_kind, TELEMETRY_KINDS};
use chrono::{DateTime, Utc};
use ou_database_agent::js::{is_js_uuid, locale_compare, utf16_prefix};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Thresholds and caps (`SCAN_TUNING_LIMITS`).
pub const MIN_FINDINGS_TO_TURN_OFF: usize = 3;
pub const MIN_STORES_TO_TURN_OFF: usize = 2;
pub const MIN_FINDINGS_TO_EXCLUDE: usize = 2;
pub const MAX_TURN_OFF_PROPOSALS_PER_RUN: usize = 5;
pub const MAX_EXCLUSION_PROPOSALS_PER_RUN: usize = 10;

/// The most marks of not sensitive one look reads (`MAX_DISMISSED_FINDINGS_READ`).
pub const MAX_DISMISSED_FINDINGS_READ: i64 = 5_000;
/// The most findings of one data type, or at one place, read to know every one was marked.
pub const MAX_FINDINGS_READ_PER_CANDIDATE: i64 = 2_000;

/// Store kinds whose scan leaves a column out by name (`COLUMN_EXCLUSION_STORE_KINDS`).
pub const COLUMN_EXCLUSION_STORE_KINDS: [&str; 3] = [
    store_kind::POSTGRESQL,
    store_kind::MYSQL,
    store_kind::SQL_SERVER,
];

/// Permission refusal for `TurnOffDataType`.
pub const TURN_OFF_DATA_TYPE_PERMISSION_MESSAGE: &str = "This turns a data type off in your Data Security settings, and you do not have permission to change them. Ask a Project Owner or Project Admin, or for Edit Data Security Setting.";
/// Permission refusal for `AddScanExclusion`.
pub const ADD_SCAN_EXCLUSION_PERMISSION_MESSAGE: &str = "This changes what a data store's scans leave out, and you do not have permission to change data stores. Ask a Project Owner or Project Admin, or for Edit Data Store.";

/// What a finding is read as for scan tuning (`TuningFinding`).
#[derive(Debug, Clone)]
pub struct TuningFinding {
    pub id: String,
    pub data_store_id: String,
    pub data_type_id: String,
    pub location: String,
    pub location_kind: Option<String>,
    pub is_suppressed: bool,
    pub is_ai_suggested: bool,
}

/// `TurnOffDataTypePlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOffDataTypePlan {
    pub data_type_id: String,
    pub data_type_name: String,
    pub findings: usize,
    pub stores: usize,
}

/// `AddScanExclusionPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddScanExclusionPlan {
    pub data_store_id: String,
    pub store_name: String,
    pub location: String,
    pub exclusion: String,
    pub findings: usize,
    pub data_type_ids: Vec<String>,
}

/// Outcome of `DataSecurity:TuneScans` (`ScanTuningOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanTuningOutcome {
    pub skipped: Option<&'static str>,
    pub types_proposed: usize,
    pub exclusions_proposed: usize,
}

fn built_in_data_type_name(id: &str) -> Option<&'static str> {
    DATA_TYPE_CATALOG
        .iter()
        .find(|info| info.id == id)
        .map(|info| info.name)
}

fn read_text(value: Option<&Value>, max_length: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| utf16_prefix(s.trim(), max_length).to_string())
        .unwrap_or_default()
}

fn read_count(value: Option<&Value>) -> usize {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n.floor() as usize)
        .unwrap_or(0)
}

/// `readTurnOffDataTypePlan`.
pub fn read_turn_off_data_type_plan(value: Option<&Value>) -> Option<TurnOffDataTypePlan> {
    let plan = value?.as_object()?;
    let data_type_id = read_text(plan.get("dataTypeId"), 100);
    built_in_data_type_name(&data_type_id)?;
    Some(TurnOffDataTypePlan {
        data_type_id,
        data_type_name: read_text(plan.get("dataTypeName"), 100),
        findings: read_count(plan.get("findings")),
        stores: read_count(plan.get("stores")),
    })
}

/// `readAddScanExclusionPlan`.
pub fn read_add_scan_exclusion_plan(value: Option<&Value>) -> Option<AddScanExclusionPlan> {
    let plan = value?.as_object()?;
    let data_store_id = read_text(plan.get("dataStoreId"), 64);
    let exclusion = read_text(plan.get("exclusion"), 500);
    if data_store_id.is_empty() || exclusion.is_empty() {
        return None;
    }
    let data_type_ids = plan
        .get("dataTypeIds")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| read_text(Some(item), 100))
                .filter(|s| !s.is_empty())
                .take(50)
                .collect()
        })
        .unwrap_or_default();
    Some(AddScanExclusionPlan {
        data_store_id,
        store_name: read_text(plan.get("storeName"), 500),
        location: read_text(plan.get("location"), 500),
        exclusion,
        findings: read_count(plan.get("findings")),
        data_type_ids,
    })
}

/// `getScanExclusionFor`.
pub fn get_scan_exclusion_for(
    kind: Option<&str>,
    location: Option<&str>,
    location_kind: Option<&str>,
) -> Option<String> {
    let location = location.unwrap_or_default().trim();
    let kind = kind.unwrap_or_default();
    if location.is_empty() || location.encode_utf16().count() > 500 {
        return None;
    }
    if TELEMETRY_KINDS.contains(&kind) && location_kind == Some("Attribute") {
        return Some(location.to_string());
    }
    if COLUMN_EXCLUSION_STORE_KINDS.contains(&kind)
        && location_kind == Some("Column")
        && location.split('.').count() >= 2
    {
        return Some(location.to_string());
    }
    None
}

/// `isExcludedAlready`.
pub fn is_excluded_already(exclusions: &[String], exclusion: &str) -> bool {
    let target = exclusion.trim().to_lowercase();
    exclusions
        .iter()
        .any(|entry| entry.trim().to_lowercase() == target)
}

/// One built-in type candidate to turn off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOffCandidate {
    pub data_type_id: String,
    pub findings: usize,
    pub stores: usize,
}

/// `getDataTypesToTurnOff`.
pub fn get_data_types_to_turn_off(
    findings: &[TuningFinding],
    disabled_data_type_ids: &HashSet<String>,
) -> Vec<TurnOffCandidate> {
    let mut by_type: HashMap<&str, (usize, usize, HashSet<&str>)> = HashMap::new();
    for finding in findings {
        if finding.is_ai_suggested || built_in_data_type_name(&finding.data_type_id).is_none() {
            continue;
        }
        let entry = by_type
            .entry(finding.data_type_id.as_str())
            .or_insert_with(|| (0, 0, HashSet::new()));
        entry.0 += 1;
        if finding.is_suppressed {
            entry.1 += 1;
        }
        entry.2.insert(finding.data_store_id.as_str());
    }

    let mut proposed: Vec<TurnOffCandidate> = by_type
        .into_iter()
        .filter_map(|(data_type_id, (total, dismissed, stores))| {
            (!disabled_data_type_ids.contains(data_type_id)
                && dismissed == total
                && total >= MIN_FINDINGS_TO_TURN_OFF
                && stores.len() >= MIN_STORES_TO_TURN_OFF)
                .then(|| TurnOffCandidate {
                    data_type_id: data_type_id.to_string(),
                    findings: total,
                    stores: stores.len(),
                })
        })
        .collect();
    proposed.sort_by(|a, b| {
        b.findings
            .cmp(&a.findings)
            .then_with(|| locale_compare(&a.data_type_id, &b.data_type_id))
    });
    proposed
}

/// Store info used by `get_locations_to_exclude`.
#[derive(Debug, Clone)]
pub struct TuningStoreInfo {
    pub kind: String,
    pub scan_exclusions: Vec<String>,
}

/// One location candidate to exclude.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusionCandidate {
    pub data_store_id: String,
    pub location: String,
    pub exclusion: String,
    pub findings: usize,
    pub data_type_ids: Vec<String>,
}

/// `getLocationsToExclude`.
pub fn get_locations_to_exclude(
    findings: &[TuningFinding],
    stores: &HashMap<String, TuningStoreInfo>,
) -> Vec<ExclusionCandidate> {
    struct PlaceAcc {
        data_store_id: String,
        location: String,
        location_kind: String,
        findings: usize,
        dismissed: usize,
        data_type_ids: HashSet<String>,
    }
    let mut by_place: HashMap<String, PlaceAcc> = HashMap::new();
    for finding in findings {
        let key = format!("{}|{}", finding.data_store_id, finding.location);
        let acc = by_place.entry(key).or_insert_with(|| PlaceAcc {
            data_store_id: finding.data_store_id.clone(),
            location: finding.location.clone(),
            location_kind: finding.location_kind.clone().unwrap_or_default(),
            findings: 0,
            dismissed: 0,
            data_type_ids: HashSet::new(),
        });
        acc.findings += 1;
        if finding.is_suppressed && !finding.is_ai_suggested {
            acc.dismissed += 1;
        }
        acc.data_type_ids.insert(finding.data_type_id.clone());
    }

    let mut proposed: Vec<ExclusionCandidate> = Vec::new();
    for acc in by_place.into_values() {
        let Some(store) = stores.get(&acc.data_store_id) else {
            continue;
        };
        if acc.dismissed != acc.findings || acc.findings < MIN_FINDINGS_TO_EXCLUDE {
            continue;
        }
        let Some(exclusion) = get_scan_exclusion_for(
            Some(&store.kind),
            Some(&acc.location),
            Some(&acc.location_kind),
        ) else {
            continue;
        };
        if is_excluded_already(&store.scan_exclusions, &exclusion) {
            continue;
        }
        let mut dt_ids: Vec<String> = acc.data_type_ids.into_iter().collect();
        dt_ids.sort();
        proposed.push(ExclusionCandidate {
            data_store_id: acc.data_store_id,
            location: acc.location,
            exclusion,
            findings: acc.findings,
            data_type_ids: dt_ids,
        });
    }
    proposed.sort_by(|a, b| {
        b.findings
            .cmp(&a.findings)
            .then_with(|| locale_compare(&a.location, &b.location))
    });
    proposed
}

/// `planTurnOffDataType`.
pub fn plan_turn_off_data_type(plan: &TurnOffDataTypePlan) -> PlannedChange {
    let name = if plan.data_type_name.is_empty() {
        plan.data_type_id.as_str()
    } else {
        plan.data_type_name.as_str()
    };
    let findings_s = plan.findings.to_string();
    let stores_s = plan.stores.to_string();
    PlannedChange {
        title: format!("Turn off {name} in your scans"),
        change_markdown: FeedMarkdown::template(
            &[
                "**",
                "** is turned off under Data Security > Settings > Data Types. No scan of the project looks for it from the next scan on.",
            ],
            &[MarkdownArg::Text(name)],
        )
        .as_str()
        .to_string(),
        reason_markdown: FeedMarkdown::template(
            &[
                "Your team marked every finding of **",
                "** not sensitive: ",
                " findings, on ",
                " stores. No scan found one your team kept.",
            ],
            &[
                MarkdownArg::Text(name),
                MarkdownArg::Text(&findings_s),
                MarkdownArg::Text(&stores_s),
            ],
        )
        .as_str()
        .to_string(),
        proof_markdown: "Its findings keep your team's decisions, and the scans stop making new ones. Turn it on again on the same page whenever you need it.".to_string(),
        undo_markdown: FeedMarkdown::template(
            &["Undo turns **", "** on again, unless someone turned it on already."],
            &[MarkdownArg::Text(name)],
        )
        .as_str()
        .to_string(),
        plan: json!({
            "dataTypeId": plan.data_type_id,
            "dataTypeName": plan.data_type_name,
            "findings": plan.findings,
            "stores": plan.stores,
        }),
        plan_key: utf16_prefix(&format!("turn-off:{}", plan.data_type_id), 100).to_string(),
        safety: None,
        meets_default_conditions: false,
        can_run_without_asking: Some(false),
        is_named_by_rule: false,
    }
}

/// `planAddScanExclusion`.
pub fn plan_add_scan_exclusion(plan: &AddScanExclusionPlan) -> PlannedChange {
    let store = if plan.store_name.is_empty() {
        "the store"
    } else {
        plan.store_name.as_str()
    };
    let findings_s = plan.findings.to_string();
    PlannedChange {
        title: format!("Leave {} out of the scans of {store}", plan.exclusion),
        change_markdown: FeedMarkdown::template(
            &[
                "`",
                "` is added to the scan exclusions of **",
                "**: its scans no longer read that place.",
            ],
            &[MarkdownArg::Text(&plan.exclusion), MarkdownArg::Text(store)],
        )
        .as_str()
        .to_string(),
        reason_markdown: FeedMarkdown::template(
            &[
                "Your team marked every finding at `",
                "` not sensitive: ",
                " findings, each of a different data type.",
            ],
            &[
                MarkdownArg::Text(&plan.location),
                MarkdownArg::Text(&findings_s),
            ],
        )
        .as_str()
        .to_string(),
        proof_markdown: "The findings there keep your team's decisions, and the scans stop making new ones. Remove the exclusion in the store's Settings whenever you need it read again.".to_string(),
        undo_markdown: FeedMarkdown::template(
            &[
                "Undo removes `",
                "` from the store's scan exclusions, unless someone removed it already.",
            ],
            &[MarkdownArg::Text(&plan.exclusion)],
        )
        .as_str()
        .to_string(),
        plan: json!({
            "dataStoreId": plan.data_store_id,
            "storeName": plan.store_name,
            "location": plan.location,
            "exclusion": plan.exclusion,
            "findings": plan.findings,
            "dataTypeIds": plan.data_type_ids,
        }),
        plan_key: utf16_prefix(
            &format!("exclude:{}:{}", plan.data_store_id, plan.exclusion).to_lowercase(),
            100,
        )
        .to_string(),
        safety: None,
        meets_default_conditions: false,
        can_run_without_asking: Some(false),
        is_named_by_rule: false,
    }
}

/// Permission refusal for approving or undoing `TurnOffDataType`.
pub fn turn_off_data_type_refusal(props: &InteractionProps) -> Option<String> {
    let table = find_table("DataSecuritySetting")?;
    (!holds_any_of(props, table.update_permissions()))
        .then(|| TURN_OFF_DATA_TYPE_PERMISSION_MESSAGE.to_string())
}

/// Permission refusal for approving or undoing `AddScanExclusion`.
pub fn add_scan_exclusion_refusal(props: &InteractionProps) -> Option<String> {
    let table = find_table("DataStore")?;
    (!holds_any_of(props, table.update_permissions()))
        .then(|| ADD_SCAN_EXCLUSION_PERMISSION_MESSAGE.to_string())
}

async fn get_or_create_setting(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(Uuid, Vec<String>), DbError> {
    let existing: Option<(Uuid, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "disabledDataTypeIds" FROM "DataSecuritySetting"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if let Some((id, raw)) = existing {
        return Ok((id, read_string_list(raw.as_ref())));
    }
    let table = find_table("DataSecuritySetting")
        .ok_or_else(|| DbError::Database("Unknown table DataSecuritySetting".to_string()))?;
    let mut row = Map::new();
    row.insert("projectId".to_string(), json!(project_id.to_string()));
    let created = service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|s| Uuid::parse_str(&s).ok())
        .ok_or_else(|| DbError::Database("Created DataSecuritySetting missing _id".to_string()))?;
    Ok((id, Vec::new()))
}

/// The texts of a list that a column holds.
pub(crate) fn read_string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `TurnOffDataTypeAction.apply`.
pub async fn apply_turn_off_data_type(
    maker: &Maker<'_>,
    plan_value: Option<&Value>,
) -> Result<ChangeMade, DbError> {
    let Some(plan) = read_turn_off_data_type_plan(plan_value) else {
        return Err(DbError::BadData(
            "This proposal no longer says which data type it turns off, so nothing was done."
                .to_string(),
        ));
    };
    let (setting_id, mut disabled) =
        get_or_create_setting(maker.service, maker.pool, maker.project_id).await?;
    let name = if plan.data_type_name.is_empty() {
        plan.data_type_id.as_str()
    } else {
        plan.data_type_name.as_str()
    };
    if disabled.contains(&plan.data_type_id) {
        return Ok(ChangeMade {
            result: json!({ "dataTypeId": plan.data_type_id, "turnedOff": false }),
            summary_markdown: FeedMarkdown::template(
                &["**", "** was turned off already, so nothing changed."],
                &[MarkdownArg::Text(name)],
            )
            .as_str()
            .to_string(),
        });
    }
    disabled.push(plan.data_type_id.clone());
    let table = find_table("DataSecuritySetting")
        .ok_or_else(|| DbError::Database("Unknown table DataSecuritySetting".to_string()))?;
    let mut update = Map::new();
    update.insert("disabledDataTypeIds".to_string(), json!(disabled));
    maker
        .service
        .update_one_by_id(table, setting_id, update, None, maker.props)
        .await?;
    Ok(ChangeMade {
        result: json!({ "dataTypeId": plan.data_type_id, "turnedOff": true }),
        summary_markdown: FeedMarkdown::template(
            &[
                "**",
                "** is turned off: no scan of the project looks for it from the next scan on.",
            ],
            &[MarkdownArg::Text(name)],
        )
        .as_str()
        .to_string(),
    })
}

/// `TurnOffDataTypeAction.undo`.
pub async fn undo_turn_off_data_type(
    maker: &Maker<'_>,
    result: Option<&Value>,
) -> Result<String, DbError> {
    let data_type_id = result
        .and_then(|v| v.get("dataTypeId"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let turned_off = result
        .and_then(|v| v.get("turnedOff"))
        .and_then(Value::as_bool)
        == Some(true);
    let (setting_id, disabled) =
        get_or_create_setting(maker.service, maker.pool, maker.project_id).await?;
    if !turned_off || data_type_id.is_empty() || !disabled.iter().any(|id| id == data_type_id) {
        return Ok("The data type was on already, so nothing changed.".to_string());
    }
    let next: Vec<String> = disabled
        .into_iter()
        .filter(|id| id != data_type_id)
        .collect();
    let table = find_table("DataSecuritySetting")
        .ok_or_else(|| DbError::Database("Unknown table DataSecuritySetting".to_string()))?;
    let mut update = Map::new();
    update.insert("disabledDataTypeIds".to_string(), json!(next));
    maker
        .service
        .update_one_by_id(table, setting_id, update, None, maker.props)
        .await?;
    Ok("The data type is on again: the next scans look for it.".to_string())
}

/// `AddScanExclusionAction.apply`.
pub async fn apply_add_scan_exclusion(
    maker: &Maker<'_>,
    plan_value: Option<&Value>,
) -> Result<ChangeMade, DbError> {
    let Some(plan) = read_add_scan_exclusion_plan(plan_value) else {
        return Err(DbError::BadData(
            "This proposal no longer says which place of which store it leaves out, so nothing was done."
                .to_string(),
        ));
    };
    if !is_js_uuid(&plan.data_store_id) {
        return Err(DbError::BadData(
            "This proposal no longer says which place of which store it leaves out, so nothing was done."
                .to_string(),
        ));
    }
    let Ok(store_id) = Uuid::parse_str(&plan.data_store_id) else {
        return Err(DbError::BadData(
            "This proposal no longer says which place of which store it leaves out, so nothing was done."
                .to_string(),
        ));
    };
    let row: Option<(Uuid, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "scanExclusions" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(maker.project_id)
    .fetch_optional(maker.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let Some((row_id, raw_exclusions)) = row else {
        return Err(DbError::BadData(
            "The store this proposal is for is gone, so nothing was done.".to_string(),
        ));
    };
    let mut exclusions = read_string_list(raw_exclusions.as_ref());
    if is_excluded_already(&exclusions, &plan.exclusion) {
        return Ok(ChangeMade {
            result: json!({ "exclusion": plan.exclusion, "added": false }),
            summary_markdown: FeedMarkdown::template(
                &[
                    "`",
                    "` was left out of the store's scans already, so nothing changed.",
                ],
                &[MarkdownArg::Text(&plan.exclusion)],
            )
            .as_str()
            .to_string(),
        });
    }
    exclusions.push(plan.exclusion.clone());
    let table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("Unknown table DataStore".to_string()))?;
    let mut update = Map::new();
    update.insert("scanExclusions".to_string(), json!(exclusions));
    maker
        .service
        .update_one_by_id(table, row_id, update, None, maker.props)
        .await?;
    Ok(ChangeMade {
        result: json!({ "exclusion": plan.exclusion, "added": true }),
        summary_markdown: FeedMarkdown::template(
            &[
                "`",
                "` is left out of the store's scans from the next one on. Remove it in the store's Settings to have it read again.",
            ],
            &[MarkdownArg::Text(&plan.exclusion)],
        )
        .as_str()
        .to_string(),
    })
}

/// `AddScanExclusionAction.undo`.
pub async fn undo_add_scan_exclusion(
    maker: &Maker<'_>,
    plan_value: Option<&Value>,
    result: Option<&Value>,
) -> Result<String, DbError> {
    let added = result.and_then(|v| v.get("added")).and_then(Value::as_bool) == Some(true);
    let plan = read_add_scan_exclusion_plan(plan_value);
    let store_id = plan
        .as_ref()
        .filter(|p| is_js_uuid(&p.data_store_id))
        .and_then(|p| Uuid::parse_str(&p.data_store_id).ok());
    let (Some(plan), Some(store_id)) = (plan, store_id) else {
        return Ok("The exclusion was removed already, so nothing changed.".to_string());
    };
    if !added {
        return Ok("The exclusion was removed already, so nothing changed.".to_string());
    }
    let row: Option<(Uuid, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "scanExclusions" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(maker.project_id)
    .fetch_optional(maker.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let Some((row_id, raw_exclusions)) = row else {
        return Ok("The exclusion was removed already, so nothing changed.".to_string());
    };
    let exclusions = read_string_list(raw_exclusions.as_ref());
    if !is_excluded_already(&exclusions, &plan.exclusion) {
        return Ok("The exclusion was removed already, so nothing changed.".to_string());
    }
    let target = plan.exclusion.trim().to_lowercase();
    let next: Vec<String> = exclusions
        .into_iter()
        .filter(|entry| entry.trim().to_lowercase() != target)
        .collect();
    let table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("Unknown table DataStore".to_string()))?;
    let mut update = Map::new();
    update.insert("scanExclusions".to_string(), json!(next));
    maker
        .service
        .update_one_by_id(table, row_id, update, None, maker.props)
        .await?;
    Ok("The exclusion was removed: the store's next scans read that place again.".to_string())
}

fn row_to_tuning_finding(row: &sqlx::postgres::PgRow) -> Option<TuningFinding> {
    let id: Uuid = row.try_get("_id").ok()?;
    let store_id: Option<Uuid> = row.try_get("dataStoreId").ok().flatten();
    Some(TuningFinding {
        id: id.to_string(),
        data_store_id: store_id
            .map(|u| u.to_string().to_lowercase())
            .unwrap_or_default(),
        data_type_id: row
            .try_get::<Option<String>, _>("dataTypeId")
            .ok()
            .flatten()
            .unwrap_or_default(),
        location: row
            .try_get::<Option<String>, _>("location")
            .ok()
            .flatten()
            .unwrap_or_default(),
        location_kind: row.try_get("locationKind").ok().flatten(),
        is_suppressed: row
            .try_get::<Option<bool>, _>("isSuppressed")
            .ok()
            .flatten()
            .unwrap_or(false),
        is_ai_suggested: row
            .try_get::<Option<bool>, _>("isAiSuggested")
            .ok()
            .flatten()
            .unwrap_or(false),
    })
}

async fn propose_disabled_data_types(
    deps: &ExecutorDeps,
    project_id: Uuid,
    dismissed: &[TuningFinding],
    work: &WorkDecision,
    verdict: WithoutAskingVerdict,
    now: DateTime<Utc>,
) -> Option<usize> {
    let pool = &deps.pool;
    let disabled_raw: Option<Option<Value>> = match sqlx::query_scalar(
        r#"SELECT "disabledDataTypeIds" FROM "DataSecuritySetting"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(raw) => raw,
        Err(error) => {
            tracing::error!(
                "DataSecurity tuning: could not read settings of project {project_id}: {error}"
            );
            return None;
        }
    };
    let disabled: HashSet<String> = read_string_list(disabled_raw.flatten().as_ref())
        .into_iter()
        .collect();

    let mut marks: HashMap<&str, (usize, HashSet<&str>)> = HashMap::new();
    for f in dismissed {
        if built_in_data_type_name(&f.data_type_id).is_none() {
            continue;
        }
        let entry = marks
            .entry(f.data_type_id.as_str())
            .or_insert_with(|| (0, HashSet::new()));
        entry.0 += 1;
        entry.1.insert(f.data_store_id.as_str());
    }

    let mut type_findings: Vec<TuningFinding> = Vec::new();
    for (data_type_id, (count, stores)) in marks {
        if disabled.contains(data_type_id)
            || count < MIN_FINDINGS_TO_TURN_OFF
            || stores.len() < MIN_STORES_TO_TURN_OFF
        {
            continue;
        }
        let rows = match sqlx::query(
            r#"SELECT "_id", "dataStoreId", "dataTypeId", "location", "locationKind",
                      "isSuppressed", "isAiSuggested"
               FROM "DataStoreFinding"
               WHERE "projectId" = $1 AND "dataTypeId" = $2 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(data_type_id)
        .bind(MAX_FINDINGS_READ_PER_CANDIDATE)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => rows,
            Err(_) => continue,
        };
        // More than one read holds: never guess "every finding".
        if rows.len() >= MAX_FINDINGS_READ_PER_CANDIDATE as usize {
            continue;
        }
        type_findings.extend(rows.iter().filter_map(row_to_tuning_finding));
    }

    let mut proposed = 0usize;
    for candidate in get_data_types_to_turn_off(&type_findings, &disabled)
        .into_iter()
        .take(MAX_TURN_OFF_PROPOSALS_PER_RUN)
    {
        let change = plan_turn_off_data_type(&TurnOffDataTypePlan {
            data_type_id: candidate.data_type_id.clone(),
            data_type_name: built_in_data_type_name(&candidate.data_type_id)
                .unwrap_or_default()
                .to_string(),
            findings: candidate.findings,
            stores: candidate.stores,
        });
        if let Ok(entry) = propose(
            deps,
            Proposal {
                project_id,
                issue: None,
                data_store_id: None,
                group_id: None,
                kind: ProposalKind::TurnOffDataType,
                change: &change,
                work,
                verdict,
                risk_score: Some(candidate.findings.min(100) as i64),
                now,
                code_tasks: None,
                clouds: None,
            },
        )
        .await
        {
            if entry.reason == DecisionReason::Proposed {
                proposed += 1;
            }
        }
    }
    Some(proposed)
}

async fn propose_location_exclusions(
    deps: &ExecutorDeps,
    project_id: Uuid,
    dismissed: &[TuningFinding],
    work: &WorkDecision,
    verdict: WithoutAskingVerdict,
    now: DateTime<Utc>,
) -> usize {
    let pool = &deps.pool;
    let mut places: HashMap<String, (&str, &str, usize)> = HashMap::new();
    for f in dismissed {
        let key = format!("{}|{}", f.data_store_id, f.location);
        let entry = places
            .entry(key)
            .or_insert((f.data_store_id.as_str(), f.location.as_str(), 0));
        entry.2 += 1;
    }
    let place_candidates: Vec<(&str, &str)> = places
        .into_values()
        .filter(|(store_id, _, count)| *count >= MIN_FINDINGS_TO_EXCLUDE && is_js_uuid(store_id))
        .map(|(store_id, location, _)| (store_id, location))
        .collect();

    if place_candidates.is_empty() {
        return 0;
    }

    let store_uuids: Vec<Uuid> = place_candidates
        .iter()
        .map(|(id, _)| *id)
        .collect::<HashSet<_>>()
        .into_iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    type StoreScanRow = (Uuid, Option<String>, Option<String>, Option<Value>);
    let store_rows: Vec<StoreScanRow> = match sqlx::query_as(
        r#"SELECT "_id", "name", "kind", "scanExclusions" FROM "DataStore"
               WHERE "projectId" = $1 AND COALESCE("isArchived", false) = false
                 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&store_uuids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(_) => return 0,
    };
    let mut store_infos: HashMap<String, TuningStoreInfo> = HashMap::new();
    let mut store_names: HashMap<String, (Uuid, String)> = HashMap::new();
    for (id, name, kind, exclusions) in store_rows {
        let key = id.to_string().to_lowercase();
        store_infos.insert(
            key.clone(),
            TuningStoreInfo {
                kind: kind.unwrap_or_default(),
                scan_exclusions: read_string_list(exclusions.as_ref()),
            },
        );
        store_names.insert(key, (id, name.unwrap_or_default()));
    }

    let mut place_findings: Vec<TuningFinding> = Vec::new();
    for (store_id, location) in place_candidates {
        let Some((store_uuid, _)) = store_names.get(store_id) else {
            continue;
        };
        if let Ok(rows) = sqlx::query(
            r#"SELECT "_id", "dataStoreId", "dataTypeId", "location", "locationKind",
                      "isSuppressed", "isAiSuggested"
               FROM "DataStoreFinding"
               WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "location" = $3
                 AND "deletedAt" IS NULL
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(*store_uuid)
        .bind(location)
        .bind(MAX_FINDINGS_READ_PER_CANDIDATE)
        .fetch_all(pool)
        .await
        {
            place_findings.extend(rows.iter().filter_map(row_to_tuning_finding));
        }
    }

    let mut proposed = 0usize;
    for candidate in get_locations_to_exclude(&place_findings, &store_infos)
        .into_iter()
        .take(MAX_EXCLUSION_PROPOSALS_PER_RUN)
    {
        let Some((store_uuid, store_name)) = store_names.get(&candidate.data_store_id) else {
            continue;
        };
        let change = plan_add_scan_exclusion(&AddScanExclusionPlan {
            data_store_id: candidate.data_store_id.clone(),
            store_name: store_name.clone(),
            location: candidate.location.clone(),
            exclusion: candidate.exclusion.clone(),
            findings: candidate.findings,
            data_type_ids: candidate.data_type_ids.clone(),
        });
        if let Ok(entry) = propose(
            deps,
            Proposal {
                project_id,
                issue: None,
                data_store_id: Some(*store_uuid),
                group_id: None,
                kind: ProposalKind::AddScanExclusion,
                change: &change,
                work,
                verdict,
                risk_score: Some(candidate.findings.min(100) as i64),
                now,
                code_tasks: None,
                clouds: None,
            },
        )
        .await
        {
            if entry.reason == DecisionReason::Proposed {
                proposed += 1;
            }
        }
    }
    proposed
}

/// `DataSecurityScanTuning.proposeForProject` (`DataSecurity:TuneScans`).
pub async fn propose_scan_tuning_for_project(
    deps: &ExecutorDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> ScanTuningOutcome {
    let mut outcome = ScanTuningOutcome::default();
    let pool = &deps.pool;

    let switches = match read_switches(pool, project_id).await {
        Ok(Some(switches)) if switches.are_on() => switches,
        Ok(_) => {
            outcome.skipped = Some("ai-off");
            return outcome;
        }
        Err(error) => {
            tracing::error!(
                "DataSecurity tuning: could not read switches of project {project_id}: {error}"
            );
            return outcome;
        }
    };

    let dismissed_rows = match sqlx::query(
        r#"SELECT "_id", "dataStoreId", "dataTypeId", "location", "locationKind",
                  "isSuppressed", "isAiSuggested"
           FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "isSuppressed" = true
             AND COALESCE("isAiSuggested", false) = false
             AND "deletedAt" IS NULL
           ORDER BY "updatedAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_DISMISSED_FINDINGS_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "DataSecurity tuning: could not read dismissed findings of project {project_id}: {error}"
            );
            return outcome;
        }
    };
    let dismissed: Vec<TuningFinding> = dismissed_rows
        .iter()
        .filter_map(row_to_tuning_finding)
        .collect();
    if dismissed.is_empty() {
        return outcome;
    }

    let work = WorkDecision {
        autonomy: Autonomy::Suggest,
        from_defaults: true,
        rule_id: None,
        rule_name: None,
    };
    let verdict = without_asking_verdict(&ChangeFacts {
        work: &work,
        safety: ChangeSafety::ChangesWhatScansLookFor,
        meets_default_conditions: false,
        can_run_without_asking: false,
        is_named_by_rule: false,
        require_two_approvals_for_riskier_changes: switches.require_two_approvals,
        changes_without_asking_this_hour: 0,
    });

    // 1. Propose built-in data types to turn off.
    let Some(types_proposed) =
        propose_disabled_data_types(deps, project_id, &dismissed, &work, verdict, now).await
    else {
        return outcome;
    };
    outcome.types_proposed = types_proposed;

    // 2. Propose store locations to exclude.
    outcome.exclusions_proposed =
        propose_location_exclusions(deps, project_id, &dismissed, &work, verdict, now).await;

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_off_and_exclusion_rules_match_node() {
        let findings = vec![
            TuningFinding {
                id: "1".to_string(),
                data_store_id: "s1".to_string(),
                data_type_id: "email-address".to_string(),
                location: "public.users.contact".to_string(),
                location_kind: Some("Column".to_string()),
                is_suppressed: true,
                is_ai_suggested: false,
            },
            TuningFinding {
                id: "2".to_string(),
                data_store_id: "s1".to_string(),
                data_type_id: "phone-number".to_string(),
                location: "public.users.contact".to_string(),
                location_kind: Some("Column".to_string()),
                is_suppressed: true,
                is_ai_suggested: false,
            },
            TuningFinding {
                id: "3".to_string(),
                data_store_id: "s2".to_string(),
                data_type_id: "email-address".to_string(),
                location: "public.leads.contact".to_string(),
                location_kind: Some("Column".to_string()),
                is_suppressed: true,
                is_ai_suggested: false,
            },
            TuningFinding {
                id: "4".to_string(),
                data_store_id: "s2".to_string(),
                data_type_id: "email-address".to_string(),
                location: "public.leads.alt".to_string(),
                location_kind: Some("Column".to_string()),
                is_suppressed: true,
                is_ai_suggested: false,
            },
        ];
        let to_turn_off = get_data_types_to_turn_off(&findings, &HashSet::new());
        assert_eq!(to_turn_off.len(), 1);
        assert_eq!(to_turn_off[0].data_type_id, "email-address");
        assert_eq!(to_turn_off[0].findings, 3);
        assert_eq!(to_turn_off[0].stores, 2);

        let mut stores = HashMap::new();
        stores.insert(
            "s1".to_string(),
            TuningStoreInfo {
                kind: store_kind::POSTGRESQL.to_string(),
                scan_exclusions: Vec::new(),
            },
        );
        let to_exclude = get_locations_to_exclude(&findings, &stores);
        assert_eq!(to_exclude.len(), 1);
        assert_eq!(to_exclude[0].exclusion, "public.users.contact");
    }
}
