//! Proving drafted custom data types on subsequent scans in shadow (Node's
//! `Server/Utils/DataSecurity/DataTypeProving.ts`, #10371, at `9d77202ce4e`).

use super::ai::plan::{ProposalKind, Work};
use super::ai::proposals::plan_fingerprint;
use super::content_scan::sampler::ContentScanResult;
use super::content_scan::setup::finder_of;
use super::data_type_proposal::{
    decide_data_type_proof, describe_share, get_offered_draft, read_data_type_proposal_plan,
    read_data_type_store_counts, to_custom_data_type_definition, to_store_variant_count,
    DataTypeDraftVariant, DataTypeProofDecision, DataTypeProposalPlan, DataTypeStoreCount,
    DataTypeStoreVariantCount, DATA_TYPE_DRAFT_VARIANTS,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_data_classifier::shadow_count::{
    compile_shadow_detectors, shadow_store_key, ShadowDetector, ShadowDraft,
};
use ou_database_agent::js::utf16_prefix;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Most drafts one project proves at once (`MAX_PROVING_PER_PROJECT`).
pub const MAX_PROVING_PER_PROJECT: i64 = 20;
/// Most projects listed by [`list_proving_project_ids`] (`MAX_PROVING_PROJECTS`).
const MAX_PROVING_PROJECTS: i64 = 5_000;
/// Optimistic retry attempts when recording one store's counts (`WRITE_ATTEMPTS`).
const WRITE_ATTEMPTS: usize = 3;

/// One proposal currently in `Proving` status (`ProvingDataType`).
#[derive(Debug, Clone)]
pub struct ProvingDataType {
    /// Proposal id.
    pub id: Uuid,
    /// Proposal version.
    pub version: i32,
    /// Parsed proposal plan.
    pub plan: DataTypeProposalPlan,
    /// Raw proposal `result` JSON object.
    pub result: Map<String, Value>,
    /// Per-store counts parsed from `result.stores`.
    pub stores: BTreeMap<String, DataTypeStoreCount>,
}

/// Shadow count key (`getShadowKey`).
pub fn shadow_key(proposal_id: Uuid, variant: DataTypeDraftVariant) -> String {
    format!("{proposal_id}:{}", variant.as_str())
}

/// Shadow drafts (AsDrafted + Narrowed) for one proving proposal (`getShadowDrafts`).
pub fn shadow_drafts_of(proving: &ProvingDataType) -> Vec<ShadowDraft> {
    DATA_TYPE_DRAFT_VARIANTS
        .iter()
        .map(|&variant| {
            let draft = match variant {
                DataTypeDraftVariant::AsDrafted => &proving.plan.draft,
                DataTypeDraftVariant::Narrowed => &proving.plan.narrowed,
            };
            ShadowDraft {
                key: shadow_key(proving.id, variant),
                definition: to_custom_data_type_definition(draft, "shadow"),
            }
        })
        .collect()
}

fn is_of_store(proving: &ProvingDataType, data_store_id: Uuid) -> bool {
    let target = data_store_id.to_string().to_lowercase();
    proving
        .plan
        .fields
        .iter()
        .any(|f| f.data_store_id.to_lowercase() == target)
}

/// `readScannedValues`: how many values the scan read at `location`, from unplaced fields or
/// classifications.
pub fn read_scanned_values(result: &ContentScanResult, location: &str) -> u64 {
    if let Some(unplaced) = result
        .unplaced_fields
        .iter()
        .find(|f| f.location == location)
    {
        return u64::try_from(unplaced.value_count).unwrap_or(0);
    }
    result
        .locations
        .iter()
        .find(|entry| entry.location == location)
        .map(|placed| {
            placed
                .classifications
                .iter()
                .map(|c| u64::try_from(c.value_count).unwrap_or(0))
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0)
}

/// English wording of a custom data type proposal (`describeDataTypeProposal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataTypeProposalDescription {
    /// Proposal title (max 500 chars).
    pub title: String,
    /// Preview markdown.
    pub change_markdown: String,
    /// Reason markdown.
    pub reason_markdown: String,
    /// Proof markdown.
    pub proof_markdown: String,
    /// Undo markdown.
    pub undo_markdown: String,
}

fn plural(count: usize, one: &str, other: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { other })
}

fn share_text(matched: u64, values: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let ratio = if values > 0 {
        matched as f64 / values as f64
    } else {
        0.0
    };
    describe_share(ratio)
}

/// `describeDataTypeProposal`.
pub fn describe_data_type_proposal(plan: &DataTypeProposalPlan) -> DataTypeProposalDescription {
    let draft = get_offered_draft(plan);
    let where_text = format!(
        "{} of {}",
        plural(plan.field_count, "field", "fields"),
        plural(plan.store_count, "store", "stores")
    );
    let proof_markdown = match &plan.proof {
        Some(proof) => {
            let group_share = share_text(proof.group_matched, proof.group_values);
            let elsewhere_share = share_text(proof.elsewhere_matched, proof.elsewhere_values);
            let stores_counted = proof.stores_counted.to_string();
            let stores_in_group = proof.stores_in_group.to_string();
            let fields_counted = proof.fields_counted.to_string();
            let fields_in_group = proof.fields_in_group.to_string();
            let first = FeedMarkdown::template(
                &[
                    "Proven on the scans of ",
                    " of its ",
                    " stores: it matches ",
                    " of the values in ",
                    " of its ",
                    " fields, and ",
                    " of values elsewhere in the same stores.",
                ],
                &[
                    MarkdownArg::Text(&stores_counted),
                    MarkdownArg::Text(&stores_in_group),
                    MarkdownArg::Text(&group_share),
                    MarkdownArg::Text(&fields_counted),
                    MarkdownArg::Text(&fields_in_group),
                    MarkdownArg::Text(&elsewhere_share),
                ],
            );
            if proof.variant == DataTypeDraftVariant::Narrowed {
                format!(
                    "{} As first drafted it matched too much elsewhere, so outside these fields it counts a value only beside one of its keywords.",
                    first.as_str()
                )
            } else {
                first.as_str().to_string()
            }
        }
        None => "It is counted on the next scan of each of its stores, before anyone is asked."
            .to_string(),
    };
    let change_first = FeedMarkdown::template(
        &[
            "Adds **",
            "** to Your Data Types (",
            ", ",
            "), found by the pattern `",
            "`, from your next scans on.",
        ],
        &[
            MarkdownArg::Text(&draft.name),
            MarkdownArg::Text(&draft.category),
            MarkdownArg::Text(&draft.sensitivity),
            MarkdownArg::Text(&draft.pattern),
        ],
    );
    let change_markdown = format!(
        "{} Add Data Type opens the form filled in, to change anything before you save it.",
        change_first.as_str()
    );
    let reason_first = FeedMarkdown::template(
        &[
            "OneUptime AI found the same kind of value, under the same kind of name, in ",
            " that no detector could place.",
        ],
        &[MarkdownArg::Text(&where_text)],
    );
    let reason_markdown = if plan.reason.is_empty() {
        reason_first.as_str().to_string()
    } else {
        let extra = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&plan.reason)]);
        format!("{} {}", reason_first.as_str(), extra.as_str())
    };
    let title = utf16_prefix(
        &format!("Add the data type {}, found in {where_text}", draft.name),
        500,
    )
    .to_string();
    DataTypeProposalDescription {
        title,
        change_markdown,
        reason_markdown,
        proof_markdown,
        undo_markdown:
            "Delete the data type under Data Security > Settings > Data Types: scans stop finding it."
                .to_string(),
    }
}

/// `DataTypeProving.listProvingProjectIds`: projects with `AddDataType` proposals currently in
/// `Proving` status.
pub async fn list_proving_project_ids(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "DataSecurityAiProposal"
           WHERE "kind" = 'AddDataType' AND "status" = 'Proving' AND "deletedAt" IS NULL
           LIMIT $1"#,
    )
    .bind(MAX_PROVING_PROJECTS)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// `DataTypeProving.readProving`: proving `AddDataType` proposals of `project_id`.
pub async fn read_proving(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ProvingDataType>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "version", "plan", "result" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "kind" = 'AddDataType' AND "status" = 'Proving'
             AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_PROVING_PER_PROJECT)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let version: i32 = row.try_get::<Option<i32>, _>("version")?.unwrap_or(0);
        let plan_val: Option<Value> = row.try_get("plan")?;
        let Some(plan) = read_data_type_proposal_plan(plan_val.as_ref()) else {
            continue;
        };
        let result_val: Option<Value> = row.try_get("result")?;
        let result = result_val
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let stores = read_data_type_store_counts(result.get("stores"));
        out.push(ProvingDataType {
            id,
            version,
            plan,
            result,
            stores,
        });
    }
    Ok(out)
}

/// `DataTypeProving.getShadowDrafts`: shadow drafts for one store.
pub async fn get_shadow_drafts_for_store(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Vec<ShadowDraft> {
    match read_proving(pool, project_id).await {
        Ok(proving) => proving
            .iter()
            .filter(|entry| is_of_store(entry, data_store_id))
            .flat_map(shadow_drafts_of)
            .collect(),
        Err(error) => {
            tracing::warn!(
                "DataSecurity: could not read the data types being proven on store {data_store_id}; it is scanned without them: {error}"
            );
            Vec::new()
        }
    }
}

/// `DataTypeProving.getShadowDetectorsForStore`.
pub async fn get_shadow_detectors_for_store(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    allowed_values: &HashSet<String>,
) -> Vec<ShadowDetector> {
    let drafts = get_shadow_drafts_for_store(pool, project_id, data_store_id).await;
    compile_shadow_detectors(&drafts, allowed_values, finder_of)
}

/// `DataTypeProving.getTelemetryShadowDetectors`: shadow detectors grouped by `shadow_store_key`.
pub async fn get_telemetry_shadow_detectors(
    pool: &PgPool,
    project_id: Uuid,
    allowed_values: &HashSet<String>,
) -> HashMap<String, Vec<ShadowDetector>> {
    let mut by_store: HashMap<String, Vec<ShadowDetector>> = HashMap::new();
    let proving = match read_proving(pool, project_id).await {
        Ok(proving) => proving,
        Err(error) => {
            tracing::warn!(
                "DataSecurity: could not read the data types being proven on project {project_id}'s telemetry; it is scanned without them: {error}"
            );
            return by_store;
        }
    };
    for entry in &proving {
        let detectors =
            compile_shadow_detectors(&shadow_drafts_of(entry), allowed_values, finder_of);
        let mut keys: HashSet<String> = HashSet::new();
        for field in &entry.plan.fields {
            if let Some(service_id) = field.service_id.as_deref().filter(|s| !s.is_empty()) {
                keys.insert(shadow_store_key(&field.store_kind, service_id));
            }
        }
        for key in keys {
            by_store
                .entry(key)
                .or_default()
                .extend(detectors.iter().cloned());
        }
    }
    by_store
}

async fn write_store_count(
    pool: &PgPool,
    proposal_id: Uuid,
    project_id: Uuid,
    data_store_id: &str,
    count: &DataTypeStoreCount,
) -> Result<bool, sqlx::Error> {
    let count_json = serde_json::to_value(count).unwrap_or(Value::Null);
    for _ in 0..WRITE_ATTEMPTS {
        let latest: Option<(i32, Option<Value>)> = sqlx::query_as(
            r#"SELECT "version", "result" FROM "DataSecurityAiProposal"
               WHERE "_id" = $1 AND "projectId" = $2 AND "status" = 'Proving'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(proposal_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
        let Some((version, result_val)) = latest else {
            return Ok(false);
        };
        let mut result = result_val
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let mut stores = result
            .get("stores")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        stores.insert(data_store_id.to_string(), count_json.clone());
        result.insert("stores".to_string(), Value::Object(stores));

        let updated = sqlx::query(
            r#"UPDATE "DataSecurityAiProposal"
               SET "result" = $3, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "status" = 'Proving' AND "version" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(proposal_id)
        .bind(version)
        .bind(Value::Object(result))
        .execute(pool)
        .await?;
        if updated.rows_affected() > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `DataTypeProving.recordStoreScan`: records shadow counts from a scan and decides any proving
/// proposals that are now complete. Never fails the scan.
pub async fn record_store_scan(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    result: &ContentScanResult,
    scanned_at: DateTime<Utc>,
) -> usize {
    if result.shadow_counts.is_empty() {
        return 0;
    }
    let proving = match read_proving(pool, project_id).await {
        Ok(proving) => proving,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not record what the data types being proven found on store {data_store_id}: {error}"
            );
            return 0;
        }
    };
    let mut recorded = 0usize;
    let store_id_str = data_store_id.to_string();
    let store_lower = store_id_str.to_lowercase();

    for entry in proving.iter().filter(|e| is_of_store(e, data_store_id)) {
        let group_locations: Vec<String> = entry
            .plan
            .fields
            .iter()
            .filter(|f| f.data_store_id.to_lowercase() == store_lower)
            .map(|f| f.location.clone())
            .collect();
        let mut variants: BTreeMap<DataTypeDraftVariant, DataTypeStoreVariantCount> =
            BTreeMap::new();
        for variant in DATA_TYPE_DRAFT_VARIANTS {
            let key = shadow_key(entry.id, variant);
            if let Some(count) = to_store_variant_count(
                result.shadow_counts.get(&key),
                &group_locations,
                |location| read_scanned_values(result, location),
            ) {
                variants.insert(variant, count);
            }
        }
        if variants.is_empty() {
            continue;
        }
        let store_count = DataTypeStoreCount {
            scanned_at: scanned_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            variants,
        };
        match write_store_count(pool, entry.id, project_id, &store_id_str, &store_count).await {
            Ok(true) => {
                recorded += 1;
                let _ = finish_if_decided(pool, project_id, entry.id, scanned_at).await;
            }
            Ok(false) => {}
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not write proving count for proposal {}: {error}",
                    entry.id
                );
            }
        }
    }
    recorded
}

/// `DataTypeProving.finishIfDecided`: decides one proving proposal if every store was counted or
/// its proving window ended. Returns `Some("propose" | "drop" | "waiting")`, or `None`.
pub async fn finish_if_decided(
    pool: &PgPool,
    project_id: Uuid,
    proposal_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<&'static str>, sqlx::Error> {
    let row: Option<(Option<Value>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "plan", "result" FROM "DataSecurityAiProposal"
           WHERE "_id" = $1 AND "projectId" = $2 AND "status" = 'Proving'
             AND "deletedAt" IS NULL"#,
    )
    .bind(proposal_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some((plan_val, result_val)) = row else {
        return Ok(None);
    };
    let Some(plan) = read_data_type_proposal_plan(plan_val.as_ref()) else {
        return Ok(None);
    };
    let mut result = result_val
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let stores = read_data_type_store_counts(result.get("stores"));
    let decision = decide_data_type_proof(&plan, &stores, now);
    match decision {
        DataTypeProofDecision::Waiting => Ok(Some("waiting")),
        DataTypeProofDecision::Drop { reason, proof } => {
            result.insert("dropReason".to_string(), json!(reason.as_str()));
            if let Some(proof) = proof {
                if let Ok(val) = serde_json::to_value(proof) {
                    result.insert("proof".to_string(), val);
                }
            }
            sqlx::query(
                r#"UPDATE "DataSecurityAiProposal"
                   SET "status" = 'Expired', "expiredAt" = $2, "result" = $3,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = 'Proving' AND "deletedAt" IS NULL"#,
            )
            .bind(proposal_id)
            .bind(now)
            .bind(Value::Object(result))
            .execute(pool)
            .await?;
            tracing::info!(
                "DataSecurity: the data type OneUptime AI drafted for project {project_id} (proposal {proposal_id}) was dropped: {}.",
                reason.as_str()
            );
            Ok(Some("drop"))
        }
        DataTypeProofDecision::Propose(proof) => {
            let proven = DataTypeProposalPlan {
                proof: Some(proof),
                ..plan
            };
            let words = describe_data_type_proposal(&proven);
            let proven_json = serde_json::to_value(&proven).unwrap_or(Value::Null);
            let fingerprint = plan_fingerprint(ProposalKind::AddDataType, &proven_json);
            sqlx::query(
                r#"UPDATE "DataSecurityAiProposal"
                   SET "status" = 'Proposed', "plan" = $2, "planFingerprint" = $3,
                       "title" = $4, "changeMarkdown" = $5, "reasonMarkdown" = $6,
                       "proofMarkdown" = $7, "undoMarkdown" = $8,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = 'Proving' AND "deletedAt" IS NULL"#,
            )
            .bind(proposal_id)
            .bind(proven_json)
            .bind(fingerprint)
            .bind(words.title)
            .bind(words.change_markdown)
            .bind(words.reason_markdown)
            .bind(words.proof_markdown)
            .bind(words.undo_markdown)
            .execute(pool)
            .await?;
            Ok(Some("propose"))
        }
    }
}

/// `DataTypeProving.finishProofs`: decides all proving drafts of `project_id` whose proving is
/// complete or timed out. Returns how many moved out of `Proving`.
pub async fn finish_proofs(pool: &PgPool, project_id: Uuid, now: DateTime<Utc>) -> usize {
    let mut decided = 0usize;
    let proving = match read_proving(pool, project_id).await {
        Ok(proving) => proving,
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not decide the data types being proven for project {project_id}: {error}"
            );
            return 0;
        }
    };
    for entry in proving {
        match finish_if_decided(pool, project_id, entry.id, now).await {
            Ok(Some("propose" | "drop")) => decided += 1,
            Ok(_) => {}
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not decide proposal {} of project {project_id}: {error}",
                    entry.id
                );
            }
        }
    }
    decided
}

/// `DataTypeProving.startProving`: creates a `Proving` `AddDataType` proposal row.
pub async fn start_proving(
    service: &PgService,
    project_id: Uuid,
    plan: &DataTypeProposalPlan,
) -> Result<Option<Uuid>, String> {
    let words = describe_data_type_proposal(plan);
    let plan_json = serde_json::to_value(plan).map_err(|e| e.to_string())?;
    let kind = ProposalKind::AddDataType;
    let fingerprint = plan_fingerprint(kind, &plan_json);
    let risk_score = (plan.field_count.saturating_mul(5)).min(100);
    let row = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        ("kind".to_string(), json!(kind.as_str())),
        ("work".to_string(), json!(Work::Judge.as_str())),
        ("safety".to_string(), json!(kind.safety().as_str())),
        ("status".to_string(), json!("Proving")),
        ("title".to_string(), json!(words.title)),
        ("changeMarkdown".to_string(), json!(words.change_markdown)),
        ("reasonMarkdown".to_string(), json!(words.reason_markdown)),
        ("proofMarkdown".to_string(), json!(words.proof_markdown)),
        ("undoMarkdown".to_string(), json!(words.undo_markdown)),
        ("plan".to_string(), plan_json),
        (
            "planKey".to_string(),
            json!(utf16_prefix(&plan.group_key, 100)),
        ),
        ("planFingerprint".to_string(), json!(fingerprint)),
        ("riskScore".to_string(), json!(risk_score)),
        ("autonomy".to_string(), json!("Suggest")),
        ("result".to_string(), json!({ "stores": {} })),
    ]);
    let table = find_table("DataSecurityAiProposal")
        .ok_or_else(|| "the schema has no table DataSecurityAiProposal".to_string())?;
    let created = service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|e| e.to_string())?;
    Ok(created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok()))
}
