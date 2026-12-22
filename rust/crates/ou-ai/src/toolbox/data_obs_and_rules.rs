//! Real Data Observability (`get_data_table_freshness`, `get_data_table_lineage`),
//! Data Security rule drafting with live store preview (`draft_data_security_rule`), and
//! documentation / Dashboard navigation (`search_docs`, `read_docs`, `find_dashboard_page`)
//! handlers on [`PgClickHouseToolExecutor`] (`#16084`).

use super::action_tools::{format_db_error, pg_table};
use super::pg_viewer_reads::{is_rbac_refusal, pg_str, pg_uuid};
use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::docs_tool_reads::{
    find_dashboard_pages, find_docs_section, installed_docs_tool_reader, normalize_docs_language,
    record_dashboard_path, DOCS_UNAVAILABLE_MESSAGE, MAX_DOCS_READ_CHARS,
};
use chrono::{DateTime, Utc};
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

const DEFAULT_LINEAGE_DEPTH: usize = 3;
const MAX_LINEAGE_DEPTH: usize = 5;
const MAX_PREVIEW_STORES: i64 = 1000;

struct AssetSummary {
    id: Uuid,
    asset_key: String,
    name: String,
    schema_name: Option<String>,
    data_store_name: Option<String>,
    data_store_kind: Option<String>,
    is_dropped: bool,
    dropped_at: Option<DateTime<Utc>>,
    last_changed_at: Option<DateTime<Utc>>,
    last_collected_at: Option<DateTime<Utc>>,
    late_at: Option<DateTime<Utc>>,
    update_interval_secs: Option<i32>,
    row_count: Option<i64>,
}

impl AssetSummary {
    fn display_name(&self) -> String {
        if let Some(schema) = self.schema_name.as_deref().filter(|s| !s.trim().is_empty()) {
            format!("{schema}.{}", self.name)
        } else if !self.asset_key.trim().is_empty() {
            self.asset_key.clone()
        } else {
            self.name.clone()
        }
    }

    fn freshness_status(&self, now: DateTime<Utc>) -> &'static str {
        if self.is_dropped {
            "dropped"
        } else if self.late_at.is_some_and(|late| late <= now) {
            "late"
        } else if self.last_changed_at.is_some() || self.update_interval_secs.is_some() {
            "fresh"
        } else {
            "learning"
        }
    }
}

fn asset_from_row(r: &sqlx::postgres::PgRow) -> AssetSummary {
    AssetSummary {
        id: r.try_get::<Uuid, _>("_id").unwrap_or_else(|_| Uuid::nil()),
        asset_key: r
            .try_get::<Option<String>, _>("assetKey")
            .ok()
            .flatten()
            .unwrap_or_default(),
        name: r
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default(),
        schema_name: r.try_get::<Option<String>, _>("schemaName").ok().flatten(),
        data_store_name: r
            .try_get::<Option<String>, _>("dataStoreName")
            .ok()
            .flatten(),
        data_store_kind: r
            .try_get::<Option<String>, _>("dataStoreKind")
            .ok()
            .flatten(),
        is_dropped: r.try_get::<bool, _>("isDropped").unwrap_or(false),
        dropped_at: r
            .try_get::<Option<DateTime<Utc>>, _>("droppedAt")
            .ok()
            .flatten(),
        last_changed_at: r
            .try_get::<Option<DateTime<Utc>>, _>("lastChangedAt")
            .ok()
            .flatten(),
        last_collected_at: r
            .try_get::<Option<DateTime<Utc>>, _>("lastCollectedAt")
            .ok()
            .flatten(),
        late_at: r
            .try_get::<Option<DateTime<Utc>>, _>("lateAt")
            .ok()
            .flatten(),
        update_interval_secs: r
            .try_get::<Option<i32>, _>("updateIntervalInSeconds")
            .ok()
            .flatten(),
        row_count: r.try_get::<Option<i64>, _>("rowCount").ok().flatten(),
    }
}

#[derive(Debug, Clone)]
struct ParsedRuleDraft {
    kind: &'static str,
    name: String,
    description: String,
    allowed_regions: Vec<String>,
    data_categories: Vec<String>,
    subject_countries: Vec<String>,
    name_regex_pattern: Option<String>,
    description_regex_pattern: Option<String>,
    cloud_tag_pattern: Option<String>,
    match_labels: Vec<String>,
    owners: Vec<String>,
    labels_to_add: Vec<String>,
}

fn read_str_vec(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_cloud_regions(sentence: &str) -> Vec<String> {
    let mut regions = Vec::new();
    let lower = sentence.to_ascii_lowercase();
    for token in sentence.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
        let t = token.trim().to_ascii_lowercase();
        let is_aws_or_gcp = (t.starts_with("us-")
            || t.starts_with("eu-")
            || t.starts_with("ap-")
            || t.starts_with("ca-")
            || t.starts_with("sa-")
            || t.starts_with("me-")
            || t.starts_with("af-")
            || t.starts_with("il-")
            || t.starts_with("europe-")
            || t.starts_with("asia-")
            || t.starts_with("northamerica-")
            || t.starts_with("southamerica-"))
            && t.matches('-').count() >= 1;
        if is_aws_or_gcp && !regions.contains(&t) {
            regions.push(t);
        }
    }
    if regions.is_empty() {
        if lower.contains("europe") || lower.contains(" eu ") || lower.ends_with(" eu") {
            regions.push("eu-west-1".to_string());
            regions.push("eu-central-1".to_string());
        } else if lower.contains("united states")
            || lower.contains(" us ")
            || lower.ends_with(" us")
        {
            regions.push("us-east-1".to_string());
            regions.push("us-west-2".to_string());
        }
    }
    regions
}

fn extract_quoted_phrases(sentence: &str) -> Vec<String> {
    let mut out = Vec::new();
    for quote in ['"', '\''] {
        let mut rest = sentence;
        while let Some(start) = rest.find(quote) {
            let after = &rest[start + 1..];
            if let Some(end) = after.find(quote) {
                let candidate = after[..end].trim();
                if !candidate.is_empty() && !out.iter().any(|s: &String| s == candidate) {
                    out.push(candidate.to_string());
                }
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
    }
    out
}

fn parse_rule_draft_from_args(args: &Value) -> Result<ParsedRuleDraft, String> {
    let sentence = arg_str(args, "sentence").unwrap_or("");
    let explicit_kind = arg_str(args, "kind").map(str::to_ascii_lowercase);
    if sentence.is_empty() && explicit_kind.is_none() {
        return Err("sentence (or kind) is required to draft a Data Security rule.".to_string());
    }
    let lower = sentence.to_ascii_lowercase();
    let kind: &'static str = match explicit_kind.as_deref() {
        Some("residency") => "residency",
        Some("owner") => "owner",
        Some("label") => "label",
        Some(other) => {
            return Err(format!(
                "Invalid kind '{other}'. Expected 'residency', 'owner', or 'label'."
            ));
        }
        None => {
            if lower.contains("region")
                || lower.contains("residen")
                || lower.contains("stay in")
                || lower.contains("must remain in")
                || lower.contains("eu ")
                || lower.contains("gdpr")
                || !extract_cloud_regions(sentence).is_empty()
            {
                "residency"
            } else if lower.contains("label ")
                || lower.contains("tag ")
                || lower.contains("add label")
                || lower.contains("apply label")
            {
                "label"
            } else {
                "owner"
            }
        }
    };

    let mut allowed_regions = read_str_vec(args, "allowedRegions");
    if kind == "residency" && allowed_regions.is_empty() {
        allowed_regions = extract_cloud_regions(sentence);
    }
    let mut data_categories = read_str_vec(args, "dataCategories");
    if data_categories.is_empty() {
        for (needle, category) in [
            ("health", "Health"),
            ("hipaa", "Health"),
            ("phi", "Health"),
            ("payment", "Financial"),
            ("pci", "Financial"),
            ("financial", "Financial"),
            ("credit card", "Financial"),
            ("personal", "Personal"),
            ("pii", "Personal"),
            ("customer", "Personal"),
        ] {
            if lower.contains(needle) && !data_categories.iter().any(|c| c == category) {
                data_categories.push(category.to_string());
            }
        }
    }
    let mut subject_countries = read_str_vec(args, "subjectCountries");
    if subject_countries.is_empty() && (lower.contains("eu ") || lower.contains("europe")) {
        subject_countries.push("EU".to_string());
    }

    let mut name_regex_pattern = arg_str(args, "nameRegexPattern").map(str::to_string);
    let description_regex_pattern = arg_str(args, "descriptionRegexPattern").map(str::to_string);
    let cloud_tag_pattern = arg_str(args, "cloudTagPattern").map(str::to_string);
    let match_labels = read_str_vec(args, "matchLabels");
    let mut owners = read_str_vec(args, "owners");
    let mut labels_to_add = read_str_vec(args, "labelsToAdd");

    // Extract simple regex / target names from plain-English sentences when not supplied explicitly.
    if name_regex_pattern.is_none() && kind != "residency" {
        if let Some(pos) = lower.find("starting with ") {
            let token = sentence[pos + "starting with ".len()..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
            if !token.is_empty() {
                name_regex_pattern = Some(format!("^{}", escape_regex_literal(token)));
            }
        } else if let Some(pos) = lower.find("matching ") {
            let token = sentence[pos + "matching ".len()..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(['"', '\'', ',', '.']);
            if !token.is_empty() {
                name_regex_pattern = Some(token.to_string());
            }
        }
    }
    if kind == "owner" && owners.is_empty() {
        for phrase in extract_quoted_phrases(sentence) {
            owners.push(phrase);
        }
        if owners.is_empty() {
            for marker in ["owned by ", "assign to ", "owner "] {
                if let Some(pos) = lower.find(marker) {
                    let rest = sentence[pos + marker.len()..].trim();
                    let candidate = rest.split(['.', ',', ';']).next().unwrap_or("").trim();
                    if !candidate.is_empty() {
                        owners.push(candidate.to_string());
                        break;
                    }
                }
            }
        }
    }
    if kind == "label" && labels_to_add.is_empty() {
        for phrase in extract_quoted_phrases(sentence) {
            labels_to_add.push(phrase);
        }
        if labels_to_add.is_empty() {
            for marker in ["label ", "with "] {
                if let Some(pos) = lower.find(marker) {
                    let candidate = sentence[pos + marker.len()..]
                        .split(['.', ',', ';'])
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !candidate.is_empty() {
                        labels_to_add.push(candidate.to_string());
                        break;
                    }
                }
            }
        }
    }

    if let Some(ref p) = name_regex_pattern {
        Regex::new(p).map_err(|e| format!("Invalid nameRegexPattern '{p}': {e}"))?;
    }
    if let Some(ref p) = description_regex_pattern {
        Regex::new(p).map_err(|e| format!("Invalid descriptionRegexPattern '{p}': {e}"))?;
    }

    let default_name = match kind {
        "residency" => {
            if allowed_regions.is_empty() {
                "Data residency rule".to_string()
            } else {
                format!("Residency in {}", allowed_regions.join(", "))
            }
        }
        "owner" => format!(
            "Owner rule{}",
            owners.first().map(|o| format!(": {o}")).unwrap_or_default()
        ),
        _ => format!(
            "Label rule{}",
            labels_to_add
                .first()
                .map(|l| format!(": {l}"))
                .unwrap_or_default()
        ),
    };
    let name = arg_str(args, "name")
        .map(str::to_string)
        .unwrap_or(default_name);
    let description = arg_str(args, "description").unwrap_or(sentence).to_string();

    Ok(ParsedRuleDraft {
        kind,
        name,
        description,
        allowed_regions,
        data_categories,
        subject_countries,
        name_regex_pattern,
        description_regex_pattern,
        cloud_tag_pattern,
        match_labels,
        owners,
        labels_to_add,
    })
}

fn escape_regex_literal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn region_matches_allowed(store_region: &str, allowed: &[String]) -> bool {
    let region = store_region.trim().to_ascii_lowercase();
    if region.is_empty() {
        return false;
    }
    allowed.iter().any(|rule_region| {
        let rr = rule_region.trim().to_ascii_lowercase();
        if rr.ends_with('*') {
            region.starts_with(rr.trim_end_matches('*'))
        } else {
            region == rr
        }
    })
}

impl PgClickHouseToolExecutor {
    /// Finds `DataAsset` rows matching `reference` (UUID, `assetKey`, `schema.name`, or `name`).
    async fn find_matching_data_assets(
        &self,
        reference: &str,
    ) -> Result<Vec<AssetSummary>, String> {
        let rows = if let Ok(asset_id) = Uuid::parse_str(reference) {
            sqlx::query(
                r#"SELECT "_id", "assetKey", "name", "schemaName", "dataStoreName", "dataStoreKind",
                          "isDropped", "droppedAt", "lastChangedAt", "lastCollectedAt", "lateAt",
                          "updateIntervalInSeconds", "rowCount"
                   FROM "DataAsset"
                   WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL
                   LIMIT 20"#,
            )
            .bind(self.caller.project_id)
            .bind(asset_id)
            .fetch_all(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"SELECT "_id", "assetKey", "name", "schemaName", "dataStoreName", "dataStoreKind",
                          "isDropped", "droppedAt", "lastChangedAt", "lastCollectedAt", "lateAt",
                          "updateIntervalInSeconds", "rowCount"
                   FROM "DataAsset"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND (
                       LOWER("assetKey") = LOWER($2)
                       OR LOWER("name") = LOWER($2)
                       OR LOWER(COALESCE("schemaName", '') || '.' || "name") = LOWER($2)
                     )
                   ORDER BY "name" ASC
                   LIMIT 20"#,
            )
            .bind(self.caller.project_id)
            .bind(reference)
            .fetch_all(&self.pool)
            .await
        }
        .map_err(|e| format!("DataAsset lookup failed: {e}"))?;
        let mut assets: Vec<AssetSummary> = rows.iter().map(asset_from_row).collect();
        if let Some((service, props)) = &self.viewer_resource_access {
            let ids: Vec<Uuid> = assets.iter().map(|a| a.id).collect();
            let readable = self
                .viewer_filter_readable_ids(service, props, "DataAsset", &ids)
                .await?;
            assets.retain(|a| readable.contains(&a.id));
        }
        Ok(assets)
    }

    async fn open_data_alerts_for_assets(
        &self,
        asset_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<Value>>, String> {
        if asset_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            r#"SELECT da."dataAssetId", a."_id" AS "alertId", a."title", a."createdAt",
                      ast."name" AS "stateName"
               FROM "DataAlert" da
               INNER JOIN "Alert" a ON a."_id" = da."alertId" AND a."deletedAt" IS NULL
               LEFT JOIN "AlertState" ast ON ast."_id" = a."currentAlertStateId"
               WHERE da."projectId" = $1 AND da."deletedAt" IS NULL
                 AND da."dataAssetId" = ANY($2)
                 AND COALESCE(ast."isResolvedState", FALSE) = FALSE
               ORDER BY a."createdAt" DESC
               LIMIT 200"#,
        )
        .bind(self.caller.project_id)
        .bind(asset_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("DataAlert lookup failed: {e}"))?;

        let readable_alerts: Option<HashSet<Uuid>> =
            if let Some((service, props)) = &self.viewer_resource_access {
                let alert_ids: Vec<Uuid> = rows
                    .iter()
                    .filter_map(|r| r.try_get::<Uuid, _>("alertId").ok())
                    .collect();
                Some(
                    self.viewer_filter_readable_ids(service, props, "Alert", &alert_ids)
                        .await?,
                )
            } else {
                None
            };

        let mut map: HashMap<Uuid, Vec<Value>> = HashMap::new();
        for r in rows {
            if let Ok(asset_id) = r.try_get::<Uuid, _>("dataAssetId") {
                let alert_id = r.try_get::<Uuid, _>("alertId").ok();
                if let Some(allowed) = &readable_alerts {
                    if !alert_id.is_some_and(|id| allowed.contains(&id)) {
                        continue;
                    }
                }
                map.entry(asset_id).or_default().push(json!({
                    "alertId": alert_id.map(|u| u.to_string()).unwrap_or_default(),
                    "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                    "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                    "createdAt": r.try_get::<Option<DateTime<Utc>>, _>("createdAt").ok().flatten().map(|t| t.to_rfc3339()),
                }));
            }
        }
        Ok(map)
    }

    /// Real `get_data_table_freshness` and `get_data_table_lineage` against PostgreSQL
    /// Data Observability tables (`#16084`).
    pub(super) async fn tool_data_observability(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(reference) = arg_str(args, "table") else {
            return Err(
                "table is required: a table's schema.table key, its name, or its ID.".to_string(),
            );
        };
        let assets = self.find_matching_data_assets(reference).await?;
        if assets.is_empty() {
            return Ok(json_outcome(
                json!({
                    "tool": tool_name,
                    "table": reference,
                    "matches": [],
                    "count": 0,
                    "message": format!("No table Data Observability watches is called \"{reference}\"."),
                }),
                0,
            ));
        }

        if tool_name == "get_data_table_freshness" {
            self.tool_data_table_freshness(reference, &assets).await
        } else {
            let depth = args
                .get("depth")
                .and_then(Value::as_u64)
                .map(|d| (d as usize).clamp(1, MAX_LINEAGE_DEPTH))
                .unwrap_or(DEFAULT_LINEAGE_DEPTH);
            self.tool_data_table_lineage(reference, &assets, depth)
                .await
        }
    }

    async fn tool_data_table_freshness(
        &self,
        reference: &str,
        assets: &[AssetSummary],
    ) -> Result<ToolExecutionOutcome, String> {
        let now = Utc::now();
        let asset_ids: Vec<Uuid> = assets.iter().map(|a| a.id).collect();
        let alerts_by_asset = self.open_data_alerts_for_assets(&asset_ids).await?;

        let check_rows = sqlx::query(
            r#"SELECT "dataAssetId", "_id", "name", "checkType", "health", "lastRunStatus",
                      "lastRunAt", "lastRunMessage", "isEnabled"
               FROM "DataCheck"
               WHERE "projectId" = $1 AND "dataAssetId" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "healthRank" ASC NULLS LAST, "name" ASC
               LIMIT 200"#,
        )
        .bind(self.caller.project_id)
        .bind(&asset_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("DataCheck lookup failed: {e}"))?;
        let mut checks_by_asset: HashMap<Uuid, Vec<Value>> = HashMap::new();
        for r in check_rows {
            if let Ok(aid) = r.try_get::<Uuid, _>("dataAssetId") {
                checks_by_asset.entry(aid).or_default().push(json!({
                    "checkId": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "checkType": r.try_get::<Option<String>, _>("checkType").ok().flatten(),
                    "health": r.try_get::<Option<String>, _>("health").ok().flatten(),
                    "lastRunStatus": r.try_get::<Option<String>, _>("lastRunStatus").ok().flatten(),
                    "lastRunAt": r.try_get::<Option<DateTime<Utc>>, _>("lastRunAt").ok().flatten().map(|t| t.to_rfc3339()),
                    "lastRunMessage": r.try_get::<Option<String>, _>("lastRunMessage").ok().flatten(),
                    "isEnabled": r.try_get::<bool, _>("isEnabled").unwrap_or(true),
                }));
            }
        }

        let pipeline_rows = sqlx::query(
            r#"SELECT DISTINCT l."downstreamDataAssetId" AS "assetId",
                      p."_id" AS "pipelineId", p."jobName", p."jobNamespace",
                      p."lastRunState", p."lastRunEndedAt", p."lastErrorMessage"
               FROM "DataAssetLineage" l
               INNER JOIN "DataPipeline" p ON p."_id" = l."dataPipelineId" AND p."deletedAt" IS NULL
               WHERE l."projectId" = $1 AND l."deletedAt" IS NULL
                 AND l."downstreamDataAssetId" = ANY($2)
               LIMIT 100"#,
        )
        .bind(self.caller.project_id)
        .bind(&asset_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("DataPipeline lookup failed: {e}"))?;
        let readable_pipelines: Option<HashSet<Uuid>> =
            if let Some((service, props)) = &self.viewer_resource_access {
                let pipeline_ids: Vec<Uuid> = pipeline_rows
                    .iter()
                    .filter_map(|r| r.try_get::<Uuid, _>("pipelineId").ok())
                    .collect();
                Some(
                    self.viewer_filter_readable_ids(service, props, "DataPipeline", &pipeline_ids)
                        .await?,
                )
            } else {
                None
            };
        let mut writers_by_asset: HashMap<Uuid, Vec<Value>> = HashMap::new();
        for r in pipeline_rows {
            if let Ok(aid) = r.try_get::<Uuid, _>("assetId") {
                let pipeline_id = r.try_get::<Uuid, _>("pipelineId").ok();
                if let Some(allowed) = &readable_pipelines {
                    if !pipeline_id.is_some_and(|id| allowed.contains(&id)) {
                        continue;
                    }
                }
                writers_by_asset.entry(aid).or_default().push(json!({
                    "pipelineId": pipeline_id.map(|u| u.to_string()).unwrap_or_default(),
                    "jobName": r.try_get::<Option<String>, _>("jobName").ok().flatten(),
                    "jobNamespace": r.try_get::<Option<String>, _>("jobNamespace").ok().flatten(),
                    "lastRunState": r.try_get::<Option<String>, _>("lastRunState").ok().flatten(),
                    "lastRunEndedAt": r.try_get::<Option<DateTime<Utc>>, _>("lastRunEndedAt").ok().flatten().map(|t| t.to_rfc3339()),
                    "lastErrorMessage": r.try_get::<Option<String>, _>("lastErrorMessage").ok().flatten(),
                }));
            }
        }

        let tables: Vec<Value> = assets
            .iter()
            .map(|a| {
                let open_alerts = alerts_by_asset.get(&a.id).cloned().unwrap_or_default();
                let checks = checks_by_asset.get(&a.id).cloned().unwrap_or_default();
                let pipelines = writers_by_asset.get(&a.id).cloned().unwrap_or_default();
                json!({
                    "dataAssetId": a.id.to_string(),
                    "table": a.display_name(),
                    "assetKey": a.asset_key,
                    "dataStoreName": a.data_store_name,
                    "dataStoreKind": a.data_store_kind,
                    "freshnessStatus": a.freshness_status(now),
                    "isDropped": a.is_dropped,
                    "droppedAt": a.dropped_at.map(|t| t.to_rfc3339()),
                    "lastChangedAt": a.last_changed_at.map(|t| t.to_rfc3339()),
                    "lastCollectedAt": a.last_collected_at.map(|t| t.to_rfc3339()),
                    "lateAt": a.late_at.map(|t| t.to_rfc3339()),
                    "updateIntervalInSeconds": a.update_interval_secs,
                    "rowCount": a.row_count,
                    "openAlerts": open_alerts,
                    "openAlertCount": open_alerts.len(),
                    "checks": checks,
                    "writingPipelines": pipelines,
                })
            })
            .collect();

        Ok(json_outcome(
            json!({
                "tool": "get_data_table_freshness",
                "table": reference,
                "tables": tables,
                "count": tables.len(),
            }),
            tables.len(),
        ))
    }

    async fn tool_data_table_lineage(
        &self,
        reference: &str,
        assets: &[AssetSummary],
        depth: usize,
    ) -> Result<ToolExecutionOutcome, String> {
        let now = Utc::now();
        let edge_rows = sqlx::query(
            r#"SELECT "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "source"
               FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               LIMIT 5000"#,
        )
        .bind(self.caller.project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("DataAssetLineage lookup failed: {e}"))?;

        let mut upstream_adj: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        let mut downstream_adj: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for r in &edge_rows {
            let up = r
                .try_get::<Option<Uuid>, _>("upstreamDataAssetId")
                .ok()
                .flatten();
            let down = r.try_get::<Uuid, _>("downstreamDataAssetId").ok();
            if let (Some(u), Some(d)) = (up, down) {
                upstream_adj.entry(d).or_default().push(u);
                downstream_adj.entry(u).or_default().push(d);
            }
        }

        let bfs = |start: Uuid, adj: &HashMap<Uuid, Vec<Uuid>>| -> Vec<(Uuid, usize, Vec<Uuid>)> {
            let mut visited: HashSet<Uuid> = HashSet::from([start]);
            let mut queue: VecDeque<(Uuid, usize, Vec<Uuid>)> = VecDeque::new();
            let mut found = Vec::new();
            queue.push_back((start, 0, Vec::new()));
            while let Some((cur, dist, path)) = queue.pop_front() {
                if dist >= depth {
                    continue;
                }
                if let Some(neighbors) = adj.get(&cur) {
                    for &next in neighbors {
                        if visited.insert(next) {
                            let mut next_path = path.clone();
                            next_path.push(next);
                            found.push((next, dist + 1, next_path.clone()));
                            queue.push_back((next, dist + 1, next_path));
                        }
                    }
                }
            }
            found
        };

        let mut all_needed_ids: HashSet<Uuid> = HashSet::new();
        let mut per_root = Vec::new();
        for root in assets {
            all_needed_ids.insert(root.id);
            let ups = bfs(root.id, &upstream_adj);
            let downs = bfs(root.id, &downstream_adj);
            for (id, _, _) in ups.iter().chain(downs.iter()) {
                all_needed_ids.insert(*id);
            }
            per_root.push((root, ups, downs));
        }

        let mut needed_vec: Vec<Uuid> = all_needed_ids.into_iter().collect();
        if let Some((service, props)) = &self.viewer_resource_access {
            let readable = self
                .viewer_filter_readable_ids(service, props, "DataAsset", &needed_vec)
                .await?;
            needed_vec.retain(|id| readable.contains(id));
        }
        let hydrated_rows = if needed_vec.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                r#"SELECT "_id", "assetKey", "name", "schemaName", "dataStoreName", "dataStoreKind",
                          "isDropped", "droppedAt", "lastChangedAt", "lastCollectedAt", "lateAt",
                          "updateIntervalInSeconds", "rowCount"
                   FROM "DataAsset"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
            )
            .bind(self.caller.project_id)
            .bind(&needed_vec)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("DataAsset lineage hydration failed: {e}"))?
        };
        let by_id: HashMap<Uuid, AssetSummary> = hydrated_rows
            .iter()
            .map(asset_from_row)
            .map(|a| (a.id, a))
            .collect();
        let alerts_by_asset = self.open_data_alerts_for_assets(&needed_vec).await?;

        let render_nodes = |entries: &[(Uuid, usize, Vec<Uuid>)]| -> Vec<Value> {
            let mut nodes: Vec<(bool, usize, Value)> = entries
                .iter()
                .filter_map(|(id, dist, _)| {
                    let asset = by_id.get(id)?;
                    let status = asset.freshness_status(now);
                    let open_alerts = alerts_by_asset.get(id).map_or(0, Vec::len);
                    let unhealthy = status == "dropped" || status == "late" || open_alerts > 0;
                    Some((
                        unhealthy,
                        *dist,
                        json!({
                            "dataAssetId": asset.id.to_string(),
                            "table": asset.display_name(),
                            "distance": dist,
                            "freshnessStatus": status,
                            "isDropped": asset.is_dropped,
                            "openAlertCount": open_alerts,
                            "isUnhealthy": unhealthy,
                        }),
                    ))
                })
                .collect();
            // Unhealthy nodes first, then nearest first (`distance` ASC).
            nodes.sort_by_key(|(unhealthy, dist, _)| (!*unhealthy, *dist));
            nodes.into_iter().map(|(_, _, v)| v).collect()
        };

        let lineages: Vec<Value> = per_root
            .iter()
            .map(|(root, ups, downs)| {
                let upstream = render_nodes(ups);
                let downstream = render_nodes(downs);
                json!({
                    "dataAssetId": root.id.to_string(),
                    "table": root.display_name(),
                    "freshnessStatus": root.freshness_status(now),
                    "depth": depth,
                    "upstream": upstream,
                    "downstream": downstream,
                    "upstreamCount": upstream.len(),
                    "downstreamCount": downstream.len(),
                })
            })
            .collect();

        Ok(json_outcome(
            json!({
                "tool": "get_data_table_lineage",
                "table": reference,
                "depth": depth,
                "lineages": lineages,
                "count": lineages.len(),
            }),
            lineages.len(),
        ))
    }

    async fn load_preview_data_stores(&self) -> Result<Vec<sqlx::postgres::PgRow>, String> {
        if let Some((service, props)) = &self.viewer_resource_access {
            let table = pg_table("DataStore")?;
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            query.insert("isArchived".to_string(), json!(false));
            let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
            let sort = Map::from_iter([("name".to_string(), json!("ASC"))]);
            let limit = u32::try_from(MAX_PREVIEW_STORES).unwrap_or(1000);
            let allowed_ids: Vec<Uuid> = match service
                .find_by(
                    table,
                    query,
                    Some(&select),
                    Some(&sort),
                    0,
                    limit,
                    props,
                    false,
                )
                .await
            {
                Ok(found) => found
                    .rows
                    .iter()
                    .filter_map(|row| pg_uuid(row, "_id"))
                    .collect(),
                Err(err) if is_rbac_refusal(&err) => return Ok(Vec::new()),
                Err(err) => {
                    return Err(format_db_error(
                        "draft_data_security_rule store preview",
                        err,
                    ))
                }
            };
            if allowed_ids.is_empty() {
                return Ok(Vec::new());
            }
            return sqlx::query(
                r#"SELECT "_id", "name", "description", "kind", "region", "sensitivity",
                          "sensitivityOverride", "dataCategories", "subjectCountries",
                          "cloudTags", "posture"
                   FROM "DataStore"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL AND "isArchived" = FALSE
                   ORDER BY "name" ASC"#,
            )
            .bind(self.caller.project_id)
            .bind(&allowed_ids)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("draft_data_security_rule store preview failed: {e}"));
        }

        sqlx::query(
            r#"SELECT "_id", "name", "description", "kind", "region", "sensitivity",
                      "sensitivityOverride", "dataCategories", "subjectCountries",
                      "cloudTags", "posture"
               FROM "DataStore"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = FALSE
               ORDER BY "name" ASC
               LIMIT $2"#,
        )
        .bind(self.caller.project_id)
        .bind(MAX_PREVIEW_STORES)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("draft_data_security_rule store preview failed: {e}"))
    }

    async fn load_preview_label_names(&self) -> Result<Vec<String>, String> {
        if let Some((service, props)) = &self.viewer_resource_access {
            let table = pg_table("Label")?;
            let query = Map::from_iter([(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            )]);
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("name".to_string(), Value::Bool(true)),
            ]);
            return match service
                .find_by(table, query, Some(&select), None, 0, 500, props, false)
                .await
            {
                Ok(found) => Ok(found
                    .rows
                    .iter()
                    .filter_map(|row| pg_str(row, "name"))
                    .collect()),
                Err(err) if is_rbac_refusal(&err) => Ok(Vec::new()),
                Err(err) => Err(format_db_error(
                    "draft_data_security_rule label lookup",
                    err,
                )),
            };
        }
        sqlx::query_scalar(
            r#"SELECT "name" FROM "Label" WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 500"#,
        )
        .bind(self.caller.project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("draft_data_security_rule label lookup failed: {e}"))
    }

    async fn load_preview_team_names(&self) -> Result<Vec<String>, String> {
        if let Some((service, props)) = &self.viewer_resource_access {
            let table = pg_table("Team")?;
            let query = Map::from_iter([(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            )]);
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("name".to_string(), Value::Bool(true)),
            ]);
            return match service
                .find_by(table, query, Some(&select), None, 0, 500, props, false)
                .await
            {
                Ok(found) => Ok(found
                    .rows
                    .iter()
                    .filter_map(|row| pg_str(row, "name"))
                    .collect()),
                Err(err) if is_rbac_refusal(&err) => Ok(Vec::new()),
                Err(err) => Err(format_db_error("draft_data_security_rule team lookup", err)),
            };
        }
        sqlx::query_scalar(
            r#"SELECT "name" FROM "Team" WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 500"#,
        )
        .bind(self.caller.project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("draft_data_security_rule team lookup failed: {e}"))
    }

    async fn load_preview_member_names(&self) -> Result<Vec<(Option<String>, String)>, String> {
        if let Some((service, props)) = &self.viewer_resource_access {
            let table = pg_table("TeamMember")?;
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            query.insert("hasAcceptedInvitation".to_string(), json!(true));
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("userId".to_string(), Value::Bool(true)),
            ]);
            let user_ids: Vec<Uuid> = match service
                .find_by(table, query, Some(&select), None, 0, 1000, props, false)
                .await
            {
                Ok(found) => {
                    let unique: HashSet<Uuid> = found
                        .rows
                        .iter()
                        .filter_map(|row| pg_uuid(row, "userId"))
                        .collect();
                    unique.into_iter().collect()
                }
                Err(err) if is_rbac_refusal(&err) => return Ok(Vec::new()),
                Err(err) => {
                    return Err(format_db_error(
                        "draft_data_security_rule member lookup",
                        err,
                    ))
                }
            };
            if user_ids.is_empty() {
                return Ok(Vec::new());
            }
            return sqlx::query_as(
                r#"SELECT "name", "email"
                   FROM "User"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&user_ids)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("draft_data_security_rule member lookup failed: {e}"));
        }
        sqlx::query_as(
            r#"SELECT DISTINCT u."name", u."email"
               FROM "TeamMember" tm
               INNER JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."deletedAt" IS NULL AND tm."hasAcceptedInvitation" = TRUE"#,
        )
        .bind(self.caller.project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("draft_data_security_rule member lookup failed: {e}"))
    }

    /// Real `draft_data_security_rule` parsing plain English (or structured fields), validating
    /// regexes, and previewing against live PostgreSQL `DataStore`, `Label`, `Team`, and `User`
    /// rows scoped to `self.caller.project_id` and `self.viewer_resource_access` (`#16084`, `#16360`).
    pub(super) async fn tool_draft_data_security_rule(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let draft = parse_rule_draft_from_args(args)?;
        let store_rows = self.load_preview_data_stores().await?;

        let name_re = draft
            .name_regex_pattern
            .as_deref()
            .map(Regex::new)
            .transpose()
            .map_err(|e| format!("Invalid nameRegexPattern: {e}"))?;
        let desc_re = draft
            .description_regex_pattern
            .as_deref()
            .map(Regex::new)
            .transpose()
            .map_err(|e| format!("Invalid descriptionRegexPattern: {e}"))?;

        let mut matched = Vec::new();
        let mut breaking = Vec::new();

        for r in &store_rows {
            let sid = r.try_get::<Uuid, _>("_id").unwrap_or_else(|_| Uuid::nil());
            let sname = r
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default();
            let sdesc = r
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let region = r
                .try_get::<Option<String>, _>("region")
                .ok()
                .flatten()
                .unwrap_or_default();
            let sensitivity = r
                .try_get::<Option<String>, _>("sensitivityOverride")
                .ok()
                .flatten()
                .or_else(|| r.try_get::<Option<String>, _>("sensitivity").ok().flatten())
                .unwrap_or_default();
            let store_cats: Vec<String> = r
                .try_get::<Option<Value>, _>("dataCategories")
                .ok()
                .flatten()
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let store_countries: Vec<String> = r
                .try_get::<Option<Value>, _>("subjectCountries")
                .ok()
                .flatten()
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();

            if draft.kind == "residency" {
                if sensitivity.eq_ignore_ascii_case("public") {
                    continue;
                }
                let cat_ok = draft.data_categories.is_empty()
                    || draft
                        .data_categories
                        .iter()
                        .any(|dc| store_cats.iter().any(|sc| sc.eq_ignore_ascii_case(dc)));
                let country_ok = draft.subject_countries.is_empty()
                    || draft
                        .subject_countries
                        .iter()
                        .any(|cc| store_countries.iter().any(|sc| sc.eq_ignore_ascii_case(cc)));
                if !cat_ok || !country_ok {
                    continue;
                }
                let entry = json!({
                    "id": sid.to_string(),
                    "name": sname,
                    "region": region,
                });
                matched.push(entry.clone());
                if !draft.allowed_regions.is_empty()
                    && !region.is_empty()
                    && !region_matches_allowed(&region, &draft.allowed_regions)
                {
                    breaking.push(entry);
                }
            } else {
                let name_ok = name_re.as_ref().is_none_or(|re| re.is_match(&sname));
                let desc_ok = desc_re.as_ref().is_none_or(|re| re.is_match(&sdesc));
                let tag_ok = draft.cloud_tag_pattern.as_deref().is_none_or(|pat| {
                    let tags_str = r
                        .try_get::<Option<Value>, _>("cloudTags")
                        .ok()
                        .flatten()
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    tags_str
                        .to_ascii_lowercase()
                        .contains(&pat.to_ascii_lowercase())
                });
                if name_ok && desc_ok && tag_ok {
                    matched.push(json!({
                        "id": sid.to_string(),
                        "name": sname,
                        "region": region,
                    }));
                }
            }
        }

        // Resolve named labels/owners against the project (viewer-scoped when running for a viewer)
        // so callers immediately see notFound items without leaking unreadable labels/teams/users.
        let mut not_found = Vec::new();
        let mut resolved_labels = Vec::new();
        if !draft.labels_to_add.is_empty() || !draft.match_labels.is_empty() {
            let label_names = self.load_preview_label_names().await?;
            for wanted in draft.match_labels.iter().chain(draft.labels_to_add.iter()) {
                if let Some(found) = label_names
                    .iter()
                    .find(|n| n.trim().eq_ignore_ascii_case(wanted))
                {
                    if !resolved_labels.contains(found) {
                        resolved_labels.push(found.clone());
                    }
                } else if !not_found.contains(wanted) {
                    not_found.push(wanted.clone());
                }
            }
        }
        let mut resolved_owners = Vec::new();
        if !draft.owners.is_empty() {
            let team_names = self.load_preview_team_names().await?;
            let member_names = self.load_preview_member_names().await?;

            for wanted in &draft.owners {
                let team_hit = team_names
                    .iter()
                    .find(|t| t.trim().eq_ignore_ascii_case(wanted))
                    .cloned();
                let user_hit = member_names.iter().find_map(|(n, e)| {
                    if e.eq_ignore_ascii_case(wanted)
                        || n.as_deref()
                            .is_some_and(|name| name.trim().eq_ignore_ascii_case(wanted))
                    {
                        Some(n.clone().unwrap_or_else(|| e.clone()))
                    } else {
                        None
                    }
                });
                if let Some(hit) = team_hit.or(user_hit) {
                    resolved_owners.push(hit);
                } else {
                    not_found.push(wanted.clone());
                }
            }
        }

        let mut draft_json = json!({
            "kind": draft.kind,
            "name": draft.name,
            "description": draft.description,
        });
        if let Some(obj) = draft_json.as_object_mut() {
            if draft.kind == "residency" {
                obj.insert("allowedRegions".to_string(), json!(draft.allowed_regions));
                obj.insert("dataCategories".to_string(), json!(draft.data_categories));
                obj.insert(
                    "subjectCountries".to_string(),
                    json!(draft.subject_countries),
                );
            } else {
                if let Some(p) = &draft.name_regex_pattern {
                    obj.insert("nameRegexPattern".to_string(), json!(p));
                }
                if let Some(p) = &draft.description_regex_pattern {
                    obj.insert("descriptionRegexPattern".to_string(), json!(p));
                }
                if let Some(p) = &draft.cloud_tag_pattern {
                    obj.insert("cloudTagPattern".to_string(), json!(p));
                }
                if !draft.match_labels.is_empty() {
                    obj.insert("matchLabels".to_string(), json!(draft.match_labels));
                }
                if draft.kind == "owner" {
                    obj.insert("owners".to_string(), json!(draft.owners));
                } else {
                    obj.insert("labelsToAdd".to_string(), json!(draft.labels_to_add));
                }
            }
        }

        let matched_count = matched.len();
        Ok(json_outcome(
            json!({
                "draft": draft_json,
                "preview": {
                    "matchedCount": matched_count,
                    "matched": matched.into_iter().take(20).collect::<Vec<_>>(),
                    "breakingCount": breaking.len(),
                    "breaking": breaking.into_iter().take(20).collect::<Vec<_>>(),
                    "resolvedLabels": resolved_labels,
                    "resolvedOwners": resolved_owners,
                    "notFound": not_found,
                },
                "note": "Nothing was saved yet. Pass the draft to save_data_security_rule after review.",
            }),
            matched_count.max(1),
        ))
    }

    /// Real `search_docs`, `read_docs`, and `find_dashboard_page` handlers (`#16084`).
    /// `search_docs` and `read_docs` use the injected/installed [`crate::docs_tool_reads::DocsToolReader`]
    /// (returning [`DOCS_UNAVAILABLE_MESSAGE`] when unwired, never a dashboard route list);
    /// `find_dashboard_page` searches the full embedded `DashboardPages.json` catalog.
    pub(super) async fn tool_help_navigation(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        match tool_name {
            "search_docs" => {
                let reader = self
                    .docs_tool_reader
                    .clone()
                    .or_else(installed_docs_tool_reader);
                let Some(reader) = reader else {
                    return Ok(ToolExecutionOutcome {
                        success: true,
                        text: DOCS_UNAVAILABLE_MESSAGE.to_string(),
                        row_count: Some(0),
                        error_message: None,
                    });
                };
                let Some(query) = arg_str(args, "query") else {
                    return Err("query is required to search OneUptime docs.".to_string());
                };
                let clipped: String = query.chars().take(300).collect();
                let language = normalize_docs_language(arg_str(args, "language"));
                let limit = arg_limit(args, 6, 10) as usize;
                let hits = reader.search(&clipped, language, limit).await;
                let pages: Vec<Value> = hits
                    .iter()
                    .map(|hit| {
                        let mut item = json!({
                            "page": hit.page,
                            "title": hit.title,
                            "group": hit.group,
                            "summary": hit.summary,
                        });
                        if let Some(obj) = item.as_object_mut() {
                            if let Some(sec) = &hit.section {
                                obj.insert("bestSection".to_string(), json!(sec.title));
                                obj.insert("anchor".to_string(), json!(sec.anchor));
                            }
                            if hit.language != language {
                                obj.insert("writtenIn".to_string(), json!(hit.language));
                            }
                        }
                        item
                    })
                    .collect();
                Ok(json_outcome(
                    json!({
                        "pages": pages,
                        "count": pages.len(),
                        "next": "Read the page that fits with read_docs (page, and section for the best section) before answering from it.",
                    }),
                    pages.len(),
                ))
            }
            "read_docs" => {
                let reader = self
                    .docs_tool_reader
                    .clone()
                    .or_else(installed_docs_tool_reader);
                let Some(reader) = reader else {
                    return Ok(ToolExecutionOutcome {
                        success: true,
                        text: DOCS_UNAVAILABLE_MESSAGE.to_string(),
                        row_count: Some(0),
                        error_message: None,
                    });
                };
                let Some(page_slug) = arg_str(args, "page") else {
                    return Err("page is required (e.g. 'monitor/website-monitor').".to_string());
                };
                let language = normalize_docs_language(arg_str(args, "language"));
                let Some(page) = reader.read_page(page_slug, language).await else {
                    return Ok(json_outcome(
                        json!({
                            "found": false,
                            "page": page_slug,
                            "message": format!("There is no docs page \"{page_slug}\". Find the page with search_docs."),
                        }),
                        0,
                    ));
                };
                let mut content = page.markdown.trim().to_string();
                let mut matched_section: Option<String> = None;
                let mut note: Option<String> = None;
                if let Some(wanted_section) = arg_str(args, "section") {
                    if let Some((sec, md)) = find_docs_section(&page, wanted_section) {
                        matched_section = Some(sec.title);
                        content = md;
                    } else {
                        note = Some(format!(
                            "This page has no section \"{wanted_section}\": the whole page follows."
                        ));
                    }
                }
                let mut is_truncated = false;
                if content.len() > MAX_DOCS_READ_CHARS {
                    let cut = content.floor_char_boundary(MAX_DOCS_READ_CHARS);
                    content.truncate(cut);
                    is_truncated = true;
                    note = Some(
                        "The page is longer than one read: it is cut here. Read the section you need by passing section."
                            .to_string(),
                    );
                }
                let sections: Vec<Value> = page
                    .sections
                    .iter()
                    .map(|s| json!({ "title": s.title, "anchor": s.anchor }))
                    .collect();
                Ok(json_outcome(
                    json!({
                        "page": page.page,
                        "title": page.title,
                        "group": page.group,
                        "writtenIn": page.language,
                        "section": matched_section,
                        "note": note,
                        "isTruncated": is_truncated,
                        "sections": sections,
                        "markdown": content,
                    }),
                    1,
                ))
            }
            _ => {
                // `find_dashboard_page`
                let project_str = self.caller.project_id.to_string();
                if let (Some(record_type), Some(record_id)) =
                    (arg_str(args, "recordType"), arg_str(args, "recordId"))
                {
                    if let Some(path) = record_dashboard_path(&project_str, record_type, record_id)
                    {
                        return Ok(json_outcome(
                            json!({
                                "pages": [{
                                    "title": format!("{record_type} {record_id}"),
                                    "path": path,
                                    "kind": "page",
                                }],
                                "count": 1,
                            }),
                            1,
                        ));
                    }
                }
                let query = arg_str(args, "query").unwrap_or("");
                let place = arg_str(args, "place");
                let hits = find_dashboard_pages(query, place, 5, false);
                let pages: Vec<Value> = hits
                    .iter()
                    .map(|p| {
                        json!({
                            "title": p.title,
                            "where": p.where_path,
                            "path": p.path.replace(":projectId", &project_str),
                            "kind": p.kind,
                        })
                    })
                    .collect();
                Ok(json_outcome(
                    json!({
                        "pages": pages,
                        "count": pages.len(),
                    }),
                    pages.len(),
                ))
            }
        }
    }
}
