//! Open-record series lookup, probe telemetry listing, and cloud resource suggestions
//! for PostgreSQL `MonitorStore`.

use super::super::{failed, id_of, ms_of, PgCoreStore};
use crate::shown_image_access::{enrich_props_for_project, extract_row_uuid, is_access_refusal};
use crate::state::{
    CloudEndpointName, CloudEndpointSuggestion, MonitorProbeTelemetry, SeriesOpenRecord,
};
use crate::DomainError;
use chrono::DateTime;
use ou_db_pg::last_checks::TIMES_OF_LAST_CHECKS;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// How many cloud resources that answer on a monitor's hosts are read, at most.
const CLOUD_RESOURCES_COMPARED: u32 = 1_000;
/// How many of them the monitor is offered to be linked to (`CLOUD_ENDPOINT_SUGGESTION_LIMIT`).
const CLOUD_RESOURCES_OFFERED: usize = 20;

type CandidateSeriesRow = (Uuid, i64, Option<String>, Option<Value>);

/// The spellings a name is compared under (`getCloudEndpointComparisonNames`): as it is written,
/// and without the "dualstack." that AWS puts before a load balancer's name in an alias.
fn spellings_of(name: &str) -> [&str; 2] {
    [name, name.strip_prefix("dualstack.").unwrap_or(name)]
}

/// What the row of one probe says of a monitor's last checks.
struct ProbeChecks {
    is_enabled: bool,
    pinged_ms: Option<i64>,
    /// By step, when it was checked and how long the answer took (`ou_db_pg::last_checks`).
    checks: Option<Value>,
}

/// A moment as JSON holds it, as its text alone or as `{"_type": "DateTime", "value": …}`.
fn moment_ms(value: &Value) -> Option<i64> {
    let text = value.get("value").unwrap_or(value).as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.timestamp_millis())
}

/// "Last checked" and "Response time" of a monitor in the list (`getProbeTelemetry`). Only its
/// enabled probes count, unless none is. It was checked last at the latest of all their pings and
/// checks, and its response time is that of the latest check which has one, whichever probe made
/// it: a check without an answer takes away neither.
fn checked_and_answered(probes: &[ProbeChecks]) -> (Option<i64>, Option<f64>) {
    let is_one_enabled = probes.iter().any(|probe| probe.is_enabled);
    let mut checked_ms = None;
    let mut answered: Option<(i64, f64)> = None;
    for probe in probes
        .iter()
        .filter(|probe| probe.is_enabled || !is_one_enabled)
    {
        checked_ms = checked_ms.max(probe.pinged_ms);
        let steps = probe.checks.as_ref().and_then(Value::as_object);
        for check in steps.into_iter().flat_map(Map::values) {
            // A moment alone is what this server kept of a check before it kept both values.
            let at = moment_ms(check.get("monitoredAt").unwrap_or(check)).or(probe.pinged_ms);
            checked_ms = checked_ms.max(at);
            let took = check.get("responseTimeInMs").and_then(Value::as_f64);
            if let Some(took) = took.filter(|ms| *ms >= 0.0) {
                let at = at.unwrap_or(0);
                if answered.is_none_or(|(latest, _)| at >= latest) {
                    answered = Some((at, took));
                }
            }
        }
    }
    (checked_ms, answered.map(|(_, took)| took))
}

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
        // How long a synthetic check took is not the time of an answer: the list shows none.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT mp."monitorId", mp."isEnabled", mp."lastPingAt",
                      CASE
                          WHEN m."monitorType" = 'Synthetic Monitor' THEN NULL
                          WHEN jsonb_typeof(mp."lastCheckTimes") = 'object'
                              THEN mp."lastCheckTimes"
                          ELSE {TIMES_OF_LAST_CHECKS}
                      END AS "checks"
               FROM "MonitorProbe" mp
               JOIN "Monitor" m ON m."_id" = mp."monitorId"
               WHERE mp."projectId" = $1 AND mp."monitorId" = ANY($2) AND mp."deletedAt" IS NULL"#
        )))
        .bind(pid)
        .bind(&mids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut probes: HashMap<String, Vec<ProbeChecks>> = HashMap::new();
        for row in &rows {
            let monitor = row.try_get::<Uuid, _>("monitorId").map_err(failed)?;
            let is_enabled: Option<bool> = row.try_get("isEnabled").map_err(failed)?;
            probes
                .entry(monitor.to_string())
                .or_default()
                .push(ProbeChecks {
                    is_enabled: is_enabled.unwrap_or(true),
                    pinged_ms: ms_of(row, "lastPingAt").map_err(failed)?,
                    checks: row.try_get("checks").map_err(failed)?,
                });
        }

        Ok(monitor_ids
            .iter()
            .map(|id| {
                let monitor_id = id.to_ascii_lowercase();
                let (last_checked_at_ms, response_time_in_ms) = probes
                    .get(&monitor_id)
                    .map_or((None, None), |probes| checked_and_answered(probes));
                MonitorProbeTelemetry {
                    monitor_id,
                    last_checked_at_ms,
                    response_time_in_ms,
                }
            })
            .collect())
    }

    /// The resources of the project that answer on one of `names`, whoever may read them.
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
        .bind(i64::from(CLOUD_RESOURCES_COMPARED))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)
    }

    pub(super) async fn suggest_cloud_resources_for_monitor_impl(
        &self,
        project_id: &str,
        monitor_id: &str,
        names: &[CloudEndpointName],
        props: &InteractionProps,
    ) -> Result<Vec<CloudEndpointSuggestion>, DomainError> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let (Some(pid), Some(mid)) = (id_of(project_id), id_of(monitor_id)) else {
            return Ok(Vec::new());
        };
        // The endpoints may be stored with "dualstack." or without it.
        let written: Vec<String> = names
            .iter()
            .flat_map(|name| {
                let [_, bare] = spellings_of(&name.name);
                [bare.to_string(), format!("dualstack.{bare}")]
            })
            .collect();
        let answering = self.cloud_resources_answering_on(pid, &written).await?;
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
                CLOUD_RESOURCES_COMPARED,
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
            let endpoints: HashSet<&str> = endpoints
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .flat_map(spellings_of)
                .collect();
            // By the first name that leads to it: the host's own before the ones it points to.
            let Some((endpoint, via)) = names.iter().find_map(|name| {
                let mut spellings = spellings_of(&name.name).into_iter();
                let endpoint = spellings.find(|spelling| endpoints.contains(spelling))?;
                Some((endpoint, &name.via))
            }) else {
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
                via: Some(via.clone()),
            });
        }
        suggestions.sort_by_cached_key(|offer| {
            (offer.name.to_lowercase(), offer.cloud_resource_id.clone())
        });
        suggestions.truncate(CLOUD_RESOURCES_OFFERED);
        Ok(suggestions)
    }
}
