//! Open-record series lookup, probe telemetry listing, and cloud resource suggestions
//! for PostgreSQL `MonitorStore`.

use super::super::{failed, flag, id_of, ms_of, text, PgCoreStore};
use super::helpers::extract_latest_response_time_ms;
use crate::cloud_reads::inventory::normalize_host;
use crate::shown_image_access::{enrich_props_for_project, extract_row_uuid, is_access_refusal};
use crate::state::{CloudEndpointSuggestion, MonitorProbeTelemetry, SeriesOpenRecord};
use crate::DomainError;
use chrono::DateTime;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// How many cloud resources a monitor is offered to be linked to, at most.
const CLOUD_RESOURCES_OFFERED: u32 = 1_000;

type CandidateSeriesRow = (Uuid, i64, Option<String>, Option<Value>);

impl PgCoreStore {
    async fn fetch_open_series_incidents(
        &self,
        pid: Uuid,
        mid: Uuid,
        fingerprints: &[String],
    ) -> Result<Vec<CandidateSeriesRow>, DomainError> {
        let first_resolved: Option<i16> = sqlx::query_scalar(
            r#"SELECT "order" FROM "IncidentState"
               WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
               ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let open_states: Vec<Uuid> = if let Some(order) = first_resolved {
            sqlx::query_scalar(
                r#"SELECT "_id" FROM "IncidentState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "order" < $2"#,
            )
            .bind(pid)
            .bind(order)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?
        } else {
            sqlx::query_scalar(
                r#"SELECT "_id" FROM "IncidentState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isResolvedState", false) = false"#,
            )
            .bind(pid)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?
        };
        if open_states.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"SELECT i."_id", COALESCE(i."incidentNumber", 0)::bigint AS "num",
                      i."seriesFingerprint", i."rolledUpSeriesFingerprints"
               FROM "Incident" i
               INNER JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
               WHERE i."projectId" = $1
                 AND im."monitorId" = $2
                 AND i."deletedAt" IS NULL
                 AND i."currentIncidentStateId" = ANY($3)
                 AND (
                   i."seriesFingerprint" = ANY($4)
                   OR (i."rolledUpSeriesFingerprints" IS NOT NULL
                       AND jsonb_typeof(i."rolledUpSeriesFingerprints") = 'array'
                       AND EXISTS (
                         SELECT 1 FROM jsonb_array_elements_text(i."rolledUpSeriesFingerprints") elem
                         WHERE elem = ANY($4)
                       ))
                 )
               ORDER BY i."createdAt" DESC, i."_id" ASC
               LIMIT 200"#,
        )
        .bind(pid)
        .bind(mid)
        .bind(&open_states)
        .bind(fingerprints)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<Uuid, _>("_id")?,
                    r.try_get::<i64, _>("num")?,
                    r.try_get::<Option<String>, _>("seriesFingerprint")?,
                    r.try_get::<Option<Value>, _>("rolledUpSeriesFingerprints")?,
                ))
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(failed)
    }

    async fn fetch_open_series_alerts(
        &self,
        pid: Uuid,
        mid: Uuid,
        fingerprints: &[String],
    ) -> Result<Vec<CandidateSeriesRow>, DomainError> {
        let first_resolved: Option<i16> = sqlx::query_scalar(
            r#"SELECT "order" FROM "AlertState"
               WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
               ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let open_states: Vec<Uuid> = if let Some(order) = first_resolved {
            sqlx::query_scalar(
                r#"SELECT "_id" FROM "AlertState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "order" < $2"#,
            )
            .bind(pid)
            .bind(order)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?
        } else {
            sqlx::query_scalar(
                r#"SELECT "_id" FROM "AlertState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isResolvedState", false) = false"#,
            )
            .bind(pid)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?
        };
        if open_states.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"SELECT a."_id", COALESCE(a."alertNumber", 0)::bigint AS "num",
                      a."seriesFingerprint", a."rolledUpSeriesFingerprints"
               FROM "Alert" a
               WHERE a."projectId" = $1
                 AND a."monitorId" = $2
                 AND a."deletedAt" IS NULL
                 AND a."currentAlertStateId" = ANY($3)
                 AND (
                   a."seriesFingerprint" = ANY($4)
                   OR (a."rolledUpSeriesFingerprints" IS NOT NULL
                       AND jsonb_typeof(a."rolledUpSeriesFingerprints") = 'array'
                       AND EXISTS (
                         SELECT 1 FROM jsonb_array_elements_text(a."rolledUpSeriesFingerprints") elem
                         WHERE elem = ANY($4)
                       ))
                 )
               ORDER BY a."createdAt" DESC, a."_id" ASC
               LIMIT 200"#,
        )
        .bind(pid)
        .bind(mid)
        .bind(&open_states)
        .bind(fingerprints)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<Uuid, _>("_id")?,
                    r.try_get::<i64, _>("num")?,
                    r.try_get::<Option<String>, _>("seriesFingerprint")?,
                    r.try_get::<Option<Value>, _>("rolledUpSeriesFingerprints")?,
                ))
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(failed)
    }

    async fn filter_readable_series_rows(
        &self,
        project_id: &str,
        pid: Uuid,
        table_name: &str,
        candidate_rows: &[CandidateSeriesRow],
        props: &InteractionProps,
    ) -> Result<HashSet<String>, DomainError> {
        if props.is_root || props.is_master_admin {
            return Ok(candidate_rows
                .iter()
                .map(|(id, ..)| id.to_string())
                .collect());
        }
        let Some(table) = find_table(table_name) else {
            return Ok(HashSet::new());
        };
        let enriched = enrich_props_for_project(&self.pool, props, project_id).await?;
        let executor = Arc::new(SqlxPgExecutor::new(self.pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::without_key());
        let id_values: Vec<Value> = candidate_rows
            .iter()
            .map(|(id, ..)| Value::String(id.to_string()))
            .collect();
        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(pid.to_string()));
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": id_values }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        match service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                u32::try_from(candidate_rows.len()).unwrap_or(200),
                &enriched,
                false,
            )
            .await
        {
            Ok(res) => Ok(res
                .rows
                .iter()
                .filter_map(|r| extract_row_uuid(r.get("_id")))
                .collect()),
            Err(err) if is_access_refusal(&err) => Ok(HashSet::new()),
            Err(err) => Err(DomainError::Internal(format!(
                "filtering readable {table_name} rows: {err}"
            ))),
        }
    }

    pub(super) async fn find_series_open_records_impl(
        &self,
        project_id: &str,
        monitor_id: &str,
        kind: &str,
        fingerprints: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<SeriesOpenRecord>, DomainError> {
        if fingerprints.is_empty() {
            return Ok(Vec::new());
        }
        let (Some(pid), Some(mid)) = (id_of(project_id), id_of(monitor_id)) else {
            return Ok(Vec::new());
        };
        let fp_set: HashSet<&str> = fingerprints.iter().map(String::as_str).collect();
        let (table_name, candidate_rows) = if kind == "Incident" {
            (
                "Incident",
                self.fetch_open_series_incidents(pid, mid, fingerprints)
                    .await?,
            )
        } else {
            (
                "Alert",
                self.fetch_open_series_alerts(pid, mid, fingerprints)
                    .await?,
            )
        };
        if candidate_rows.is_empty() {
            return Ok(Vec::new());
        }
        let readable_ids = self
            .filter_readable_series_rows(project_id, pid, table_name, &candidate_rows, props)
            .await?;
        let mut out = Vec::new();
        for (id, number, primary_fp, rolled_up) in candidate_rows {
            let id_str = id.to_string();
            if !readable_ids.contains(&id_str) {
                continue;
            }
            let mut matched = Vec::new();
            if let Some(fp) = primary_fp {
                if fp_set.contains(fp.as_str()) {
                    matched.push(fp);
                }
            }
            if let Some(Value::Array(arr)) = rolled_up {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        if fp_set.contains(s) && !matched.iter().any(|existing| existing == s) {
                            matched.push(s.to_string());
                        }
                    }
                }
            }
            if !matched.is_empty() {
                out.push(SeriesOpenRecord {
                    id: id_str,
                    number,
                    fingerprints: matched,
                });
            }
        }
        Ok(out)
    }

    pub(super) async fn list_monitor_probe_telemetry_impl(
        &self,
        project_id: &str,
        monitor_ids: &[String],
    ) -> Result<Vec<MonitorProbeTelemetry>, DomainError> {
        if monitor_ids.is_empty() {
            return Ok(Vec::new());
        }
        let Some(pid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let mids: Vec<Uuid> = monitor_ids.iter().filter_map(|s| id_of(s)).collect();
        let type_rows = sqlx::query(
            r#"SELECT "_id", "monitorType" FROM "Monitor"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&mids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut monitor_types: HashMap<String, String> = HashMap::new();
        for row in &type_rows {
            let id = row.try_get::<Uuid, _>("_id").map_err(failed)?.to_string();
            let mtype = text(row, "monitorType").map_err(failed)?;
            monitor_types.insert(id, mtype);
        }

        let probe_rows = sqlx::query(
            r#"SELECT "monitorId", "isEnabled", "lastPingAt", "lastCheckTimes", "lastMonitoringLog"
               FROM "MonitorProbe"
               WHERE "projectId" = $1 AND "monitorId" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&mids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut best: HashMap<String, (bool, Option<i64>, Option<f64>)> = HashMap::new();
        for row in &probe_rows {
            let mid = row
                .try_get::<Uuid, _>("monitorId")
                .map_err(failed)?
                .to_string();
            let is_enabled = flag(row, "isEnabled").map_err(failed)?;
            let last_ping_ms = ms_of(row, "lastPingAt").map_err(failed)?;
            let last_check_times: Option<Value> = row.try_get("lastCheckTimes").map_err(failed)?;
            let last_log: Option<Value> = row.try_get("lastMonitoringLog").map_err(failed)?;

            let mut checked_ms = last_ping_ms;
            if let Some(Value::Object(map)) = &last_check_times {
                for v in map.values() {
                    let parsed = v
                        .as_str()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.timestamp_millis())
                        .or_else(|| v.as_i64());
                    if let Some(ts) = parsed {
                        if checked_ms.is_none_or(|cur| ts > cur) {
                            checked_ms = Some(ts);
                        }
                    }
                }
            }

            let is_synthetic = monitor_types
                .get(&mid)
                .is_some_and(|t| t == "Synthetic Monitor" || t == "SyntheticMonitor");
            let response_ms = if is_synthetic {
                None
            } else {
                extract_latest_response_time_ms(last_log.as_ref())
            };

            let replace = match best.get(&mid) {
                None => true,
                Some((prev_enabled, prev_ms, _)) => {
                    if is_enabled != *prev_enabled {
                        is_enabled
                    } else {
                        checked_ms.unwrap_or(i64::MIN) > prev_ms.unwrap_or(i64::MIN)
                    }
                }
            };
            if replace {
                best.insert(mid, (is_enabled, checked_ms, response_ms));
            }
        }

        Ok(monitor_ids
            .iter()
            .map(|id| {
                let norm = id.to_ascii_lowercase();
                let (_, last_checked_at_ms, response_time_in_ms) =
                    best.get(&norm).copied().unwrap_or((false, None, None));
                MonitorProbeTelemetry {
                    monitor_id: norm,
                    last_checked_at_ms,
                    response_time_in_ms,
                }
            })
            .collect())
    }

    /// The resources of the project that answer on one of `names`, whoever may read them: at most
    /// as many as are offered.
    async fn cloud_resources_answering_on(
        &self,
        project_id: Uuid,
        names: &[String],
    ) -> Result<Vec<Uuid>, DomainError> {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "CloudResource"
               WHERE "projectId" = $1
                 AND "isArchived" = false
                 AND "deletedAt" IS NULL
                 AND jsonb_typeof("cloudEndpoints") = 'array'
                 AND "cloudEndpoints" ?| $2::text[]
               ORDER BY "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(names)
        .bind(i64::from(CLOUD_RESOURCES_OFFERED))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)
    }

    pub(super) async fn suggest_cloud_resources_for_monitor_impl(
        &self,
        project_id: &str,
        monitor_id: &str,
        hosts: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<CloudEndpointSuggestion>, DomainError> {
        if hosts.is_empty() {
            return Ok(Vec::new());
        }
        let (Some(pid), Some(mid)) = (id_of(project_id), id_of(monitor_id)) else {
            return Ok(Vec::new());
        };
        // As the endpoints are stored: AWS puts "dualstack." before a load balancer's name in an
        // alias, and not where the load balancer itself reports it.
        let names: Vec<String> = hosts
            .iter()
            .map(|host| normalize_host(Some(&Value::from(host.as_str()))))
            .filter(|host| !host.is_empty())
            .flat_map(|host| {
                let name = host.strip_prefix("dualstack.").unwrap_or(&host);
                [name.to_string(), format!("dualstack.{name}")]
            })
            .collect();
        if names.is_empty() {
            return Ok(Vec::new());
        }

        let answering = self.cloud_resources_answering_on(pid, &names).await?;
        if answering.is_empty() {
            return Ok(Vec::new());
        }

        let linked_ids: HashSet<String> = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "cloudResourceId" FROM "MonitorCloudResource" WHERE "monitorId" = $1"#,
        )
        .bind(mid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?
        .into_iter()
        .map(|u| u.to_string())
        .collect();

        let Some(table) = find_table("CloudResource") else {
            return Ok(Vec::new());
        };
        let enriched = enrich_props_for_project(&self.pool, props, project_id).await?;
        let executor = Arc::new(SqlxPgExecutor::new(self.pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::without_key());
        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(pid.to_string()));
        query.insert("isArchived".to_string(), Value::Bool(false));
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": answering }),
        );
        let mut select = Map::new();
        for col in [
            "_id",
            "name",
            "cloudResourceType",
            "cloudProvider",
            "cloudEndpoints",
        ] {
            select.insert(col.to_string(), Value::Bool(true));
        }
        let rows = match service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                CLOUD_RESOURCES_OFFERED,
                &enriched,
                false,
            )
            .await
        {
            Ok(res) => res.rows,
            Err(err) if is_access_refusal(&err) => return Ok(Vec::new()),
            Err(err) => {
                return Err(DomainError::Internal(format!(
                    "reading CloudResource for suggestions: {err}"
                )));
            }
        };

        let mut suggestions = Vec::new();
        for row in rows {
            let Some(cid) = extract_row_uuid(row.get("_id")) else {
                continue;
            };
            if linked_ids.contains(&cid) {
                continue;
            }
            let endpoints = row.get("cloudEndpoints").and_then(Value::as_array);
            let Some(endpoint) = endpoints
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .find(|endpoint| names.iter().any(|name| name == endpoint))
            else {
                continue;
            };
            suggestions.push(CloudEndpointSuggestion {
                cloud_resource_id: cid,
                name: row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                resource_type: row
                    .get("cloudResourceType")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                provider: row
                    .get("cloudProvider")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                endpoint: endpoint.to_string(),
                via: None,
            });
        }
        Ok(suggestions)
    }
}
