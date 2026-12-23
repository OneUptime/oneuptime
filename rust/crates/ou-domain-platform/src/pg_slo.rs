//! PostgreSQL persistence for SLOs, burn rate rules, and error budget policy tiers.

use crate::pg_store::{failed, id_of, id_text, PgPlatformStore, SYSTEM_ACTOR};
use crate::slo::{compute_burn_rate, ReleaseCheckMeasurement};
use crate::slo_metric_counting::{
    count_recent_metric_events, SLO_METRIC_COUNT_TIME_LIMIT_SECONDS,
    SLO_RELEASE_CHECK_VERSION_ATTRIBUTE,
};
use crate::slo_request_filter::{parse_slo_request_filter, request_filter_statement};
use crate::state::{
    MonitorTimelineEntry, SliType, SloBurnRateRuleRecord, SloErrorBudgetPolicyTierRecord,
    SloEventBucket, SloMetricQueryConfig, SloMultiMonitorMode, SloRecord, SloStatus, SloWindowType,
    StoreResult,
};
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, parse_datetime_value, to_array_text, wire_value_to_f64,
    ChParamType, ClickHouseClient, QuerySettings, Statement, StatementGenerator,
    TimeoutOverflowMode,
};
use ou_schema_ir::find_ch_table;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

const SLO_COLUMNS: &str = r#"
    "_id", "projectId", "name", "sliType",
    "targetPercentage"::float8 AS "targetPercentage",
    "windowType", "windowDays", "timezone", "multiMonitorMode",
    "metricQueryConfig", "sloStatus", "atRiskThresholdPercentage",
    "currentErrorBudgetPolicyTierId", "currentErrorBudgetPolicyTierName",
    "deploymentsAllowed", "deploymentsFrozenAt"
"#;

fn parse_sli_type(raw: &str) -> SliType {
    match raw {
        "Monitor Uptime" => SliType::MonitorUptime,
        "Request Success" => SliType::RequestSuccess,
        "Request Latency" => SliType::RequestLatency,
        "Metric" => SliType::Metric,
        _ => SliType::MonitorUptime,
    }
}

fn parse_window_type(raw: &str) -> SloWindowType {
    match raw {
        "Calendar Month" => SloWindowType::CalendarMonth,
        _ => SloWindowType::Rolling,
    }
}

fn parse_multi_monitor_mode(raw: &str) -> SloMultiMonitorMode {
    match raw {
        "Monitor Seconds Average" => SloMultiMonitorMode::MonitorSecondsAverage,
        _ => SloMultiMonitorMode::AnyDown,
    }
}

fn parse_slo_status(raw: &str) -> SloStatus {
    match raw {
        "Healthy" => SloStatus::Healthy,
        "At Risk" => SloStatus::AtRisk,
        "Budget Exhausted" => SloStatus::BudgetExhausted,
        "Misconfigured" => SloStatus::Misconfigured,
        "Paused" => SloStatus::Paused,
        // "Waiting" means set up cleanly and awaiting the first measurement.
        _ => SloStatus::Healthy,
    }
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

impl PgPlatformStore {
    async fn fetch_slo_event_buckets(
        &self,
        project_id: &str,
        slo_id: &str,
    ) -> StoreResult<Vec<SloEventBucket>> {
        let Some(ch) = self.clickhouse() else {
            return Ok(Vec::new());
        };
        let mut stmt = Statement::from_sql(
            "SELECT bucketStart, metricName, argMax(value, version) AS val FROM ",
        );
        stmt.push_identifier(ch.database());
        stmt.push_sql(".SloHistory WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND sloId = ");
        stmt.push_param(ChParamType::String, slo_id.to_string());
        stmt.push_sql(
            " AND metricName IN ('good.count', 'total.count') \
             GROUP BY bucketStart, metricName \
             ORDER BY bucketStart ASC",
        );

        let rows = ch
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
            .map_err(|err| {
                tracing::warn!(
                    error = %err,
                    project_id = %project_id,
                    slo_id = %slo_id,
                    "Failed to read SloHistory event buckets from ClickHouse."
                );
                PlatformError::ServiceUnavailable {
                    message: "OneUptime could not reach its analytics database. Please try again in a moment."
                        .to_string(),
                    retry_after_secs: None,
                }
            })?;

        let mut by_bucket: BTreeMap<DateTime<Utc>, (u64, u64)> = BTreeMap::new();
        for row in &rows {
            let Some(bucket_start) = row
                .get("bucketStart")
                .and_then(|v| parse_datetime_value(v).ok())
            else {
                continue;
            };
            let Some(metric_name) = row.get("metricName").and_then(Value::as_str) else {
                continue;
            };
            let val = row
                .get("val")
                .and_then(|v| wire_value_to_f64(v, "SloHistory.value").ok())
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| v.round() as u64)
                .unwrap_or(0);
            let entry = by_bucket.entry(bucket_start).or_insert((0, 0));
            match metric_name {
                "good.count" => entry.0 = val,
                "total.count" => entry.1 = val,
                _ => {}
            }
        }

        Ok(by_bucket
            .into_iter()
            .map(|(bucket_start, (good_count, total_count))| SloEventBucket {
                bucket_start,
                good_count,
                total_count,
                service_version: None,
            })
            .collect())
    }

    async fn hydrate_slo(&self, row: &PgRow) -> StoreResult<SloRecord> {
        let slo_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id = id_text(row, "projectId").map_err(failed)?;
        let sli_type_raw: String = row.try_get("sliType").map_err(failed)?;
        let window_type_raw: String = row.try_get("windowType").map_err(failed)?;
        let multi_mode_raw: String = row.try_get("multiMonitorMode").map_err(failed)?;
        let slo_status_raw: String = row.try_get("sloStatus").map_err(failed)?;
        let window_days_i32: i32 = row.try_get("windowDays").map_err(failed)?;
        let at_risk_i32: i32 = row.try_get("atRiskThresholdPercentage").map_err(failed)?;
        let metric_query_config = row
            .try_get::<Option<Value>, _>("metricQueryConfig")
            .map_err(failed)?
            .and_then(|val| serde_json::from_value::<SloMetricQueryConfig>(val).ok());

        let monitor_rows = sqlx::query(
            r#"SELECT m."_id", m."name", m."firstMeasuredAt"
               FROM "ServiceLevelObjectiveMonitor" sm
               JOIN "Monitor" m ON m."_id" = sm."monitorId" AND m."deletedAt" IS NULL
               WHERE sm."serviceLevelObjectiveId" = $1
               ORDER BY m."_id" ASC"#,
        )
        .bind(slo_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut monitor_uuids = Vec::with_capacity(monitor_rows.len());
        let mut monitor_ids = Vec::with_capacity(monitor_rows.len());
        let mut monitor_names = BTreeMap::new();
        let mut monitor_first_measured_at = BTreeMap::new();

        for mrow in &monitor_rows {
            let mid: Uuid = mrow.try_get("_id").map_err(failed)?;
            let mid_str = mid.to_string();
            let name: String = mrow.try_get("name").map_err(failed)?;
            let first_measured: Option<DateTime<Utc>> =
                mrow.try_get("firstMeasuredAt").map_err(failed)?;
            monitor_uuids.push(mid);
            monitor_ids.push(mid_str.clone());
            monitor_names.insert(mid_str.clone(), name);
            if let Some(ts) = first_measured {
                monitor_first_measured_at.insert(mid_str, ts);
            }
        }

        let down_status_rows = sqlx::query(
            r#"SELECT "monitorStatusId"
               FROM "ServiceLevelObjectiveDownMonitorStatus"
               WHERE "serviceLevelObjectiveId" = $1
               ORDER BY "monitorStatusId" ASC"#,
        )
        .bind(slo_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let mut downtime_status_ids = Vec::with_capacity(down_status_rows.len());
        for drow in &down_status_rows {
            downtime_status_ids.push(id_text(drow, "monitorStatusId").map_err(failed)?);
        }
        // Fallback matching Node SloEvaluator: when no explicit downtime statuses
        // are configured on the SLO, every non-operational monitor status counts
        // as downtime (Degraded, Offline, etc.), not just `isOfflineState = true`.
        if downtime_status_ids.is_empty() {
            if let Some(proj_uuid) = id_of(&project_id) {
                let fallback_rows = sqlx::query(
                    r#"SELECT "_id" FROM "MonitorStatus"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                         AND COALESCE("isOperationalState", false) = false
                       ORDER BY "_id" ASC"#,
                )
                .bind(proj_uuid)
                .fetch_all(self.pool())
                .await
                .map_err(failed)?;
                for frow in &fallback_rows {
                    downtime_status_ids.push(id_text(frow, "_id").map_err(failed)?);
                }
            }
        }

        let monitor_timelines = if monitor_uuids.is_empty() {
            Vec::new()
        } else {
            let trows = sqlx::query(
                r#"SELECT "monitorId", "monitorStatusId",
                          COALESCE("startsAt", "createdAt") AS "startsAt",
                          "endsAt", "isMonitoringOff"
                   FROM "MonitorStatusTimeline"
                   WHERE "monitorId" = ANY($1) AND "deletedAt" IS NULL
                   ORDER BY COALESCE("startsAt", "createdAt") ASC, "_id" ASC"#,
            )
            .bind(&monitor_uuids)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;

            let mut entries = Vec::with_capacity(trows.len());
            for trow in &trows {
                entries.push(MonitorTimelineEntry {
                    monitor_id: id_text(trow, "monitorId").map_err(failed)?,
                    status_id: id_text(trow, "monitorStatusId").map_err(failed)?,
                    starts_at: trow.try_get("startsAt").map_err(failed)?,
                    ends_at: trow.try_get("endsAt").map_err(failed)?,
                    is_monitoring_off: trow.try_get("isMonitoringOff").map_err(failed)?,
                });
            }
            entries
        };

        let sli_type = parse_sli_type(&sli_type_raw);
        let slo_id_str = slo_id.to_string();
        let event_buckets = if sli_type.is_event_sli() {
            self.fetch_slo_event_buckets(&project_id, &slo_id_str)
                .await?
        } else {
            Vec::new()
        };

        Ok(SloRecord {
            id: slo_id_str,
            project_id,
            name: row.try_get("name").map_err(failed)?,
            sli_type,
            target_percentage: row.try_get("targetPercentage").map_err(failed)?,
            window_type: parse_window_type(&window_type_raw),
            window_days: u32::try_from(window_days_i32).ok(),
            timezone: row.try_get("timezone").map_err(failed)?,
            multi_monitor_mode: parse_multi_monitor_mode(&multi_mode_raw),
            monitor_ids,
            monitor_names,
            downtime_status_ids,
            monitor_timelines,
            monitor_first_measured_at,
            event_buckets,
            metric_query_config,
            status: parse_slo_status(&slo_status_raw),
            at_risk_threshold_percentage: f64::from(at_risk_i32),
            active_policy_tier_id: row
                .try_get::<Option<Uuid>, _>("currentErrorBudgetPolicyTierId")
                .map_err(failed)?
                .map(|u| u.to_string()),
            active_policy_tier_name: row
                .try_get("currentErrorBudgetPolicyTierName")
                .map_err(failed)?,
            deployments_allowed: row.try_get("deploymentsAllowed").map_err(failed)?,
            deployments_frozen_at: row.try_get("deploymentsFrozenAt").map_err(failed)?,
        })
    }

    pub(crate) async fn pg_get_slo(
        &self,
        project_id: &str,
        slo_id: &str,
    ) -> StoreResult<Option<SloRecord>> {
        let (Some(project_uuid), Some(slo_uuid)) = (id_of(project_id), id_of(slo_id)) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {SLO_COLUMNS}
               FROM "ServiceLevelObjective"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
        );
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(slo_uuid)
            .bind(project_uuid)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?
        else {
            return Ok(None);
        };
        self.hydrate_slo(&row).await.map(Some)
    }

    pub(crate) async fn pg_list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"SELECT {SLO_COLUMNS}
               FROM "ServiceLevelObjective"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_uuid)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
        let mut slos = Vec::with_capacity(rows.len());
        for row in &rows {
            slos.push(self.hydrate_slo(row).await?);
        }
        Ok(slos)
    }

    pub(crate) async fn pg_list_burn_rate_rules(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloBurnRateRuleRecord>> {
        let Some(slo_uuid) = id_of(slo_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "serviceLevelObjectiveId", "projectId", "name",
                      "burnRateThreshold"::float8 AS "burnRateThreshold",
                      "longWindowInMinutes", "shortWindowInMinutes",
                      "refireSuppressionMinutes", "alertSeverityId", "isEnabled"
               FROM "ServiceLevelObjectiveBurnRateRule"
               WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(slo_uuid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut extreme_cache: BTreeMap<Uuid, (Option<Uuid>, Option<Uuid>)> = BTreeMap::new();
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let project_uuid: Uuid = row.try_get("projectId").map_err(failed)?;
            let severity_id: Option<Uuid> = row.try_get("alertSeverityId").map_err(failed)?;
            let alert_severity = if let Some(sev_id) = severity_id {
                let (most, least) = if let Some(pair) = extreme_cache.get(&project_uuid) {
                    *pair
                } else {
                    let most: Option<Uuid> = sqlx::query_scalar(
                        r#"SELECT "_id" FROM "AlertSeverity"
                           WHERE "projectId" = $1
                             AND "deletedAt" IS NULL
                             AND COALESCE("isArchived", FALSE) = FALSE
                           ORDER BY "order" ASC NULLS LAST, "_id" ASC LIMIT 1"#,
                    )
                    .bind(project_uuid)
                    .fetch_optional(self.pool())
                    .await
                    .map_err(failed)?;
                    let least: Option<Uuid> = sqlx::query_scalar(
                        r#"SELECT "_id" FROM "AlertSeverity"
                           WHERE "projectId" = $1
                             AND "deletedAt" IS NULL
                             AND COALESCE("isArchived", FALSE) = FALSE
                           ORDER BY "order" DESC NULLS LAST, "_id" DESC LIMIT 1"#,
                    )
                    .bind(project_uuid)
                    .fetch_optional(self.pool())
                    .await
                    .map_err(failed)?;
                    extreme_cache.insert(project_uuid, (most, least));
                    (most, least)
                };
                if most == Some(sev_id) {
                    "MostSevere".to_string()
                } else if least == Some(sev_id) {
                    "LeastSevere".to_string()
                } else {
                    sev_id.to_string()
                }
            } else {
                String::new()
            };

            let long_win: i32 = row.try_get("longWindowInMinutes").map_err(failed)?;
            let short_win: i32 = row.try_get("shortWindowInMinutes").map_err(failed)?;
            let refire: Option<i32> = row.try_get("refireSuppressionMinutes").map_err(failed)?;

            out.push(SloBurnRateRuleRecord {
                id: id_text(row, "_id").map_err(failed)?,
                slo_id: id_text(row, "serviceLevelObjectiveId").map_err(failed)?,
                project_id: project_uuid.to_string(),
                name: row.try_get("name").map_err(failed)?,
                budget_percentage: 0.0,
                burn_rate_threshold: row.try_get("burnRateThreshold").map_err(failed)?,
                long_window_in_minutes: u32::try_from(long_win).unwrap_or(0),
                short_window_in_minutes: u32::try_from(short_win).unwrap_or(0),
                refire_suppression_minutes: refire.and_then(|v| u32::try_from(v).ok()),
                alert_severity,
                is_enabled: row.try_get("isEnabled").map_err(failed)?,
            });
        }
        Ok(out)
    }

    pub(crate) async fn pg_add_burn_rate_rules(
        &self,
        rules: Vec<SloBurnRateRuleRecord>,
    ) -> StoreResult<()> {
        if rules.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool().begin().await.map_err(failed)?;
        for rule in &rules {
            let (Some(id), Some(slo_id), Some(project_id)) = (
                id_of(&rule.id),
                id_of(&rule.slo_id),
                id_of(&rule.project_id),
            ) else {
                return Err(failed(sqlx::Error::Protocol(
                    "A burn rate rule's IDs must be UUIDs.".to_string(),
                )));
            };
            let alert_severity_id: Option<Uuid> = match rule.alert_severity.trim() {
                "MostSevere" => sqlx::query_scalar(
                    r#"SELECT "_id" FROM "AlertSeverity"
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                       ORDER BY "order" ASC NULLS LAST, "_id" ASC LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?,
                "LeastSevere" => sqlx::query_scalar(
                    r#"SELECT "_id" FROM "AlertSeverity"
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                       ORDER BY "order" DESC NULLS LAST, "_id" DESC LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?,
                other => {
                    if let Some(sev_uuid) = id_of(other) {
                        sqlx::query_scalar(
                            r#"SELECT "_id" FROM "AlertSeverity"
                               WHERE "_id" = $1
                                 AND "projectId" = $2
                                 AND "deletedAt" IS NULL
                                 AND COALESCE("isArchived", FALSE) = FALSE"#,
                        )
                        .bind(sev_uuid)
                        .bind(project_id)
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(failed)?
                    } else {
                        None
                    }
                }
            };

            let long_win = i32::try_from(rule.long_window_in_minutes).unwrap_or(i32::MAX);
            let short_win = i32::try_from(rule.short_window_in_minutes).unwrap_or(i32::MAX);
            let refire = rule
                .refire_suppression_minutes
                .map(|v| i32::try_from(v).unwrap_or(i32::MAX));

            sqlx::query(
                r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule" (
                       "_id", "projectId", "serviceLevelObjectiveId", "name", "isEnabled",
                       "burnRateThreshold", "longWindowInMinutes", "shortWindowInMinutes",
                       "refireSuppressionMinutes", "alertSeverityId", "version",
                       "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES (
                       $1, $2, $3, $4, $5, $6::float8::numeric, $7, $8, $9, $10, 1,
                       $11, now(), now()
                   )
                   ON CONFLICT ("_id") DO UPDATE SET
                       "name" = EXCLUDED."name",
                       "isEnabled" = EXCLUDED."isEnabled",
                       "burnRateThreshold" = EXCLUDED."burnRateThreshold",
                       "longWindowInMinutes" = EXCLUDED."longWindowInMinutes",
                       "shortWindowInMinutes" = EXCLUDED."shortWindowInMinutes",
                       "refireSuppressionMinutes" = EXCLUDED."refireSuppressionMinutes",
                       "alertSeverityId" = EXCLUDED."alertSeverityId",
                       "deletedAt" = NULL,
                       "version" = "ServiceLevelObjectiveBurnRateRule"."version" + 1,
                       "updatedAt" = now()"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(slo_id)
            .bind(truncate_chars(&rule.name, 100))
            .bind(rule.is_enabled)
            .bind(rule.burn_rate_threshold)
            .bind(long_win)
            .bind(short_win)
            .bind(refire)
            .bind(alert_severity_id)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }

    pub(crate) async fn pg_list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>> {
        let Some(slo_uuid) = id_of(slo_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "serviceLevelObjectiveId", "projectId", "name",
                      "thresholdPercentage"::float8 AS "thresholdPercentage",
                      "whatWeDo", "freezesDeployments"
               FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
               WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL
               ORDER BY "thresholdPercentage" DESC, "_id" ASC"#,
        )
        .bind(slo_uuid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(SloErrorBudgetPolicyTierRecord {
                id: id_text(row, "_id").map_err(failed)?,
                slo_id: id_text(row, "serviceLevelObjectiveId").map_err(failed)?,
                project_id: id_text(row, "projectId").map_err(failed)?,
                name: row.try_get("name").map_err(failed)?,
                threshold_percentage: row.try_get("thresholdPercentage").map_err(failed)?,
                what_we_do: row.try_get("whatWeDo").map_err(failed)?,
                freezes_deployments: row.try_get("freezesDeployments").map_err(failed)?,
            });
        }
        Ok(out)
    }

    pub(crate) async fn pg_add_policy_tiers(
        &self,
        tiers: Vec<SloErrorBudgetPolicyTierRecord>,
    ) -> StoreResult<()> {
        if tiers.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool().begin().await.map_err(failed)?;
        for tier in &tiers {
            let (Some(id), Some(slo_id), Some(project_id)) = (
                id_of(&tier.id),
                id_of(&tier.slo_id),
                id_of(&tier.project_id),
            ) else {
                return Err(failed(sqlx::Error::Protocol(
                    "An error budget policy tier's IDs must be UUIDs.".to_string(),
                )));
            };
            sqlx::query(
                r#"INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier" (
                       "_id", "projectId", "serviceLevelObjectiveId", "name",
                       "thresholdPercentage", "whatWeDo", "freezesDeployments", "isEnabled",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES (
                       $1, $2, $3, $4, $5::float8::numeric, $6, $7, true, 1, $8, now(), now()
                   )
                   ON CONFLICT ("_id") DO UPDATE SET
                       "name" = EXCLUDED."name",
                       "thresholdPercentage" = EXCLUDED."thresholdPercentage",
                       "whatWeDo" = EXCLUDED."whatWeDo",
                       "freezesDeployments" = EXCLUDED."freezesDeployments",
                       "deletedAt" = NULL,
                       "version" = "ServiceLevelObjectiveErrorBudgetPolicyTier"."version" + 1,
                       "updatedAt" = now()"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(slo_id)
            .bind(truncate_chars(&tier.name, 100))
            .bind(tier.threshold_percentage)
            .bind(&tier.what_we_do)
            .bind(tier.freezes_deployments)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }
}

/// Live ClickHouse release-check measurement for Request Success, Request Latency, and Metric
/// SLOs (`SloReleaseCheckMeasurement.measureRequests`), querying `SpanItemV3` / `MetricItemV3`
/// directly over `[window_start, window_end)` and optionally filtering by `serviceVersion`
/// (`attributes['resource.service.version']`).
pub(crate) async fn measure_live_event_release_check(
    pool: &PgPool,
    ch: &ClickHouseClient,
    slo: &SloRecord,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    service_version: Option<&str>,
) -> Result<ReleaseCheckMeasurement, PlatformError> {
    let (Some(project_uuid), Some(slo_uuid)) = (id_of(&slo.project_id), id_of(&slo.id)) else {
        return Err(PlatformError::NotFound(
            "Service Level Objective not found.".to_string(),
        ));
    };

    let service_rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "serviceId"
           FROM "ServiceLevelObjectiveService"
           WHERE "serviceLevelObjectiveId" = $1
           ORDER BY "serviceId" ASC"#,
    )
    .bind(slo_uuid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let service_ids: Vec<String> = service_rows.into_iter().map(|id| id.to_string()).collect();

    let is_metric = slo.sli_type == SliType::Metric;
    if service_ids.is_empty() {
        return Err(PlatformError::BadData(
            if is_metric {
                "This SLO measures a metric, but no services are chosen, so there are no events to check. Choose the services whose metric it measures first."
            } else {
                "This SLO measures requests, but no services are chosen, so there are no requests to check. Choose the services whose requests it measures first."
            }
            .to_string(),
        ));
    }

    let (good_count, total_count) = if is_metric {
        let metric_cfg = slo.metric_query_config.as_ref().ok_or_else(|| {
            PlatformError::BadData(
                "This Metric SLO has no metric it can count. Choose its metric, and how its good events are told apart, first."
                    .to_string(),
            )
        })?;
        count_recent_metric_events(
            ch,
            &slo.project_id,
            &service_ids,
            metric_cfg,
            (window_start, window_end),
            service_version,
        )
        .await
        .map_err(|err| map_live_ch_error(&slo.project_id, &slo.id, err))?
    } else {
        let cfg_row = sqlx::query(
            r#"SELECT "latencyThresholdInMilliseconds"::float8 AS "latencyThresholdInMilliseconds",
                      "requestFilter"
               FROM "ServiceLevelObjective"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(slo_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
        let latency_threshold_ms: Option<f64> = cfg_row
            .as_ref()
            .and_then(|row| row.try_get("latencyThresholdInMilliseconds").ok())
            .flatten();
        let request_filter: Option<String> = cfg_row
            .as_ref()
            .and_then(|row| row.try_get("requestFilter").ok())
            .flatten();

        if slo.sli_type == SliType::RequestLatency
            && !latency_threshold_ms.is_some_and(|v| v.is_finite() && v >= 1.0)
        {
            return Err(PlatformError::BadData(
                "This Request Latency SLO has no latency threshold, so no request can be checked as fast enough. Set its latency threshold first."
                    .to_string(),
            ));
        }

        let terms = parse_slo_request_filter(request_filter.as_deref())
            .map_err(|err| PlatformError::BadData(err.message()))?;
        let span_table = find_ch_table("SpanItemV3").ok_or_else(|| {
            PlatformError::Internal("The SpanItemV3 table is not known.".to_string())
        })?;
        let generator = StatementGenerator::new(span_table, ch.database());

        let mut stmt = Statement::from_sql("SELECT count() AS totalCount, ");
        if slo.sli_type == SliType::RequestLatency {
            let threshold_ns = (latency_threshold_ms.unwrap_or(0.0) * 1_000_000.0).round() as i64;
            stmt.push_sql("countIf(durationUnixNano > ");
            stmt.push_param(ChParamType::Int64, threshold_ns.to_string());
            stmt.push_sql(") AS badCount");
        } else {
            stmt.push_sql("countIf(statusCode = 2) AS badCount");
        }
        stmt.push_sql(" FROM ");
        stmt.push_identifier(ch.database());
        stmt.push_sql(".SpanItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, slo.project_id.clone());
        stmt.push_sql(" AND startTime >= ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(window_start),
        );
        stmt.push_sql(" AND startTime < ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(window_end),
        );
        stmt.push_sql(" AND isEntrySpan = 1 AND primaryEntityId IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&service_ids));
        stmt.push_sql(" AND retentionDate >= now()");
        if let Some(version) = service_version.map(str::trim).filter(|v| !v.is_empty()) {
            stmt.push_sql(" AND attributes[");
            stmt.push_param(
                ChParamType::String,
                SLO_RELEASE_CHECK_VERSION_ATTRIBUTE.to_string(),
            );
            stmt.push_sql("] = ");
            stmt.push_param(ChParamType::String, version.to_string());
        }
        stmt.append(
            &request_filter_statement(&generator, &terms).map_err(|err| {
                PlatformError::BadData(format!("The request filter could not be compiled: {err}"))
            })?,
        );

        let settings = QuerySettings {
            max_execution_time_secs: Some(SLO_METRIC_COUNT_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            bound_scan_memory: true,
            ..QuerySettings::default()
        };
        let rows = ch
            .query_statement_json_values(&stmt, &settings)
            .await
            .map_err(|err| {
                tracing::warn!(
                    error = %err,
                    project_id = %slo.project_id,
                    slo_id = %slo.id,
                    "Failed to count live SpanItemV3 requests for SLO release check."
                );
                PlatformError::ServiceUnavailable {
                    message: "OneUptime could not reach its analytics database. Please try again in a moment."
                        .to_string(),
                    retry_after_secs: None,
                }
            })?;
        let parse_count = |val: Option<&Value>| -> u64 {
            val.and_then(|v| wire_value_to_f64(v, "count").ok())
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v.round() as u64)
                .unwrap_or(0)
        };
        let total = parse_count(rows.first().and_then(|row| row.get("totalCount")));
        let bad = parse_count(rows.first().and_then(|row| row.get("badCount"))).min(total);
        (total.saturating_sub(bad), total)
    };

    let bad = total_count.saturating_sub(good_count) as f64;
    let burn_rate = compute_burn_rate(bad, total_count as f64, slo.target_percentage)?;
    let sli_percentage =
        (total_count > 0).then(|| (good_count as f64 / total_count as f64) * 100.0);

    Ok(ReleaseCheckMeasurement {
        burn_rate,
        sli_percentage,
        good_request_count: Some(good_count),
        total_request_count: Some(total_count),
        measured_seconds: None,
    })
}

fn map_live_ch_error(project_id: &str, slo_id: &str, err: String) -> PlatformError {
    if err.starts_with("Failed to count") {
        tracing::warn!(
            error = %err,
            project_id = %project_id,
            slo_id = %slo_id,
            "Failed to count live MetricItemV3 events for SLO release check."
        );
        PlatformError::ServiceUnavailable {
            message:
                "OneUptime could not reach its analytics database. Please try again in a moment."
                    .to_string(),
            retry_after_secs: None,
        }
    } else {
        PlatformError::BadData(err)
    }
}
