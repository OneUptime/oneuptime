//! ClickHouse telemetry and security tool handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::feature_flags::attributes::Verdict;
use crate::feature_flags::cohorts::{self, Request as FeatureFlagCohortRequest};
use crate::feature_flags::format::{format_comparisons, DEFAULT_FLAG_LIMIT, MAX_FLAG_LIMIT};
use crate::telemetry_read_scope::TelemetryScope;
use crate::tool_serialize::arg_time_range;
use chrono::Utc;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

impl PgClickHouseToolExecutor {
    pub(super) async fn run_ch_select(&self, query: &ChSelectQuery) -> Result<Vec<Value>, String> {
        let Some(ch) = &self.clickhouse else {
            return Err(
                "ClickHouse query client is not configured for telemetry tool execution."
                    .to_string(),
            );
        };
        let sql = self.build_ch_select_sql(query).await?;
        ch.query_json_rows(&sql).await
    }

    pub(super) async fn tool_ch_feature_flag_impact(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let ch = self
            .clickhouse
            .as_deref()
            .and_then(ClickHouseQueryClient::native_client)
            .ok_or_else(|| {
                "ClickHouse client is not configured for feature flag impact analysis.".to_string()
            })?;

        let window = arg_time_range(args.as_object().unwrap_or(&Map::new()), Utc::now(), 1, 7)?;
        let service_id = arg_str(args, "serviceId").map(ToString::to_string);
        let flag_key = arg_str(args, "flagKey");
        let only_regressions = args
            .get("onlyRegressions")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let limit = usize::try_from(
            args.get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(DEFAULT_FLAG_LIMIT)
                .clamp(1, MAX_FLAG_LIMIT),
        )
        .unwrap_or(DEFAULT_FLAG_LIMIT as usize);

        // Leave out company AI tools' chats unless this caller may read them.
        let excluded_ai_services: Vec<String> = if self.reads_company_ai_chats {
            Vec::new()
        } else {
            crate::insight_scan::restricted_service_ids(&self.pool, self.caller.project_id)
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "the company AI tools' services were not read");
                    COMPANY_AI_CHATS_NOT_LEFT_OUT_MESSAGE.to_string()
                })?
                .into_iter()
                .collect()
        };
        let excluded_opt =
            (!excluded_ai_services.is_empty()).then_some(excluded_ai_services.as_slice());
        let requested_ids: Option<Vec<String>> = service_id.map(|id| vec![id]);

        let (spans, rum) = match &self.telemetry_scopes {
            Some(scopes) => {
                let Some(span_scope) = scopes.get(SPANS_TABLE) else {
                    return Err(TELEMETRY_NOT_HELD_MESSAGE.to_string());
                };
                let spans = span_scope.to_service_filter(requested_ids.as_deref(), excluded_opt);
                let rum = scopes
                    .get("RumSessionV1")
                    .map(|scope| scope.to_service_filter(requested_ids.as_deref(), None));
                (spans, rum)
            }
            None => {
                let spans = TelemetryScope::project_wide()
                    .to_service_filter(requested_ids.as_deref(), excluded_opt);
                let rum = Some(
                    TelemetryScope::project_wide()
                        .to_service_filter(requested_ids.as_deref(), None),
                );
                (spans, rum)
            }
        };

        let project_id = self.caller.project_id.to_string();
        let cohorts = cohorts::read(
            ch,
            &FeatureFlagCohortRequest {
                project_id: &project_id,
                start: window.start,
                end: window.end,
                spans,
                rum,
                flag_key,
            },
        )
        .await
        .map_err(|error| format!("ClickHouse query failed: {error}"))?;

        let names = self
            .read_feature_flag_service_names(&cohorts.service_ids())
            .await;
        let compared = cohorts.compare(&names, 1.0);
        let mut comparisons = compared.comparisons;
        if only_regressions {
            comparisons.retain(|comparison| comparison.verdict == Verdict::Regression);
        }
        let found = comparisons.len();
        comparisons.truncate(limit);
        let was_truncated = found > comparisons.len() || compared.truncated_flags;
        let (serialized, _citation) =
            format_comparisons(&comparisons, flag_key, only_regressions, was_truncated);
        Ok(ToolExecutionOutcome {
            success: true,
            text: serialized.text,
            row_count: Some(serialized.row_count),
            error_message: None,
            details: None,
        })
    }

    pub(super) async fn read_feature_flag_service_names(
        &self,
        ids: &[String],
    ) -> HashMap<String, String> {
        let valid_uuids: Vec<Uuid> = ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id.trim()).ok())
            .collect::<HashSet<Uuid>>()
            .into_iter()
            .collect();
        if valid_uuids.is_empty() {
            return HashMap::new();
        }
        if let Some((service, props)) = &self.viewer_resource_access {
            if let Some(table) = ou_db_pg::find_table("Service") {
                let id_values: Vec<Value> = valid_uuids
                    .iter()
                    .map(|id| Value::String(id.to_string()))
                    .collect();
                let mut query = Map::new();
                query.insert(
                    "projectId".to_string(),
                    Value::String(self.caller.project_id.to_string()),
                );
                query.insert(
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": id_values }),
                );
                let mut select = Map::new();
                select.insert("_id".to_string(), Value::Bool(true));
                select.insert("name".to_string(), Value::Bool(true));
                let limit = u32::try_from(valid_uuids.len()).unwrap_or(u32::MAX);
                if let Ok(found) = service
                    .find_by(table, query, Some(&select), None, 0, limit, props, false)
                    .await
                {
                    return found
                        .rows
                        .into_iter()
                        .filter_map(|row| {
                            let id = row.get("_id").and_then(Value::as_str)?;
                            let name = row.get("name").and_then(Value::as_str)?;
                            Some((id.to_lowercase(), name.to_string()))
                        })
                        .collect();
                }
            }
            return HashMap::new();
        }

        let rows = sqlx::query(
            r#"SELECT "_id"::text AS id, "name"
               FROM "Service"
               WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(self.caller.project_id)
        .bind(&valid_uuids)
        .fetch_all(&self.pool)
        .await;
        match rows {
            Ok(rows) => rows
                .into_iter()
                .filter_map(|row| {
                    let id: String = row.try_get("id").ok()?;
                    let name: String = row.try_get("name").ok()?;
                    Some((id.to_lowercase(), name))
                })
                .collect(),
            Err(error) => {
                tracing::debug!(%error, "query_feature_flag_impact: could not resolve service names");
                HashMap::new()
            }
        }
    }

    pub(super) async fn tool_ch_threat_intel(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let values: Vec<String> = args
            .get("values")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("'{}'", ch_escape(&s.to_lowercase())))
                    .collect()
            })
            .unwrap_or_default();
        if values.is_empty() {
            return Ok(json_outcome(json!({ "indicators": [], "count": 0 }), 0));
        }
        let query = ChSelectQuery::new(
            "indicatorValue, argMax(indicatorType, version) AS indicatorType, \
             argMax(confidence, version) AS confidence, argMax(feedName, version) AS source",
            "ThreatIntelIndicatorItemV1",
            vec![format!("lowerUTF8(indicatorValue) IN ({})", values.join(","))],
            "GROUP BY feedId, indicatorValue, stixId \
             HAVING argMax(revoked, version) = false \
                AND argMax(retentionDate, version) >= now() \
                AND (argMax(validFrom, version) = toDateTime64(0, 9) OR argMax(validFrom, version) <= now()) \
                AND (argMax(validUntil, version) = toDateTime64(0, 9) OR argMax(validUntil, version) >= now()) \
             LIMIT 50",
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "indicators": rows, "count": n }), n))
    }

    // --- Run-Only Tools ---
}

#[cfg(test)]
#[path = "clickhouse_tools_tests.rs"]
mod coverage_tests;
