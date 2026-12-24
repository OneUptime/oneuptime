//! Real Data Observability (`get_data_table_freshness`, `get_data_table_lineage`) and
//! documentation / Dashboard navigation (`search_docs`, `read_docs`, `find_dashboard_page`)
//! handlers on [`PgClickHouseToolExecutor`] (`#16084`).

use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::docs_tool_reads::{
    find_dashboard_pages, find_docs_section, installed_docs_tool_reader, normalize_docs_language,
    record_dashboard_path, DOCS_UNAVAILABLE_MESSAGE, MAX_DOCS_READ_CHARS,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

const DEFAULT_LINEAGE_DEPTH: usize = 3;
const MAX_LINEAGE_DEPTH: usize = 5;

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
                        details: None,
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
                        details: None,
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
