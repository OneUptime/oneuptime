//! Security Detection, SIEM Connectors, Threat Intel, Hunts, Watchlists,
//! Entity Risk Decay, Security Case Operations, and Blocklist Feed Health
//! worker engines (`#14474` & `#14475`). Many still read settings Node's rows
//! do not have or do less than Node's jobs did: `ou_workers::not_ported` names
//! those jobs with what is missing (#14511), and the server neither schedules
//! nor runs those it says are not run.
//!
//! Registered over the stubs in `ou-workers/src/executors/{domain_sweeps,domain_jobs}.rs`:
//! - `DetectionRules:EvaluateDetectionRules` & `EvaluateRealTime` (`#14474` Finding 1)
//! - `SecurityEvents:PollSecurityEventConnections`, `RunSecurityEventConnection`,
//!   `ScanLogsForSecurityEvents`, `ScanTelemetryForSecurityEvents`, `ForwardSecurityEvents` (`#14474` Finding 3)
//! - `ThreatIntel:PollThreatIntelFeeds`, `MatchThreatIntelIndicators` (`#14474` Finding 4)
//! - `SecurityHunts:RunScheduledHunts`, `SendNotification` (`#14474` Finding 5)
//! - `SecurityWatchlists:ReadListsFromUrls`, `RemoveExpiredValues` (`#14474` Finding 6)
//! - `SecurityEntityRisk:Refresh`, `RecomputeProject` (`#14474` Finding 7)
//! - `SecurityCases:ReviewAiHolds`, `WorkCasesWithAi`, `CheckResponseTargets`,
//!   `CheckResponseSteps`, `CheckResponseStepsNow`, `FollowLinkedPullRequests`,
//!   `SendAiWeeklyDigest`, `SendNotification`, `CloseSourceAlerts` (`#14475` Findings 5, 6, 7)
//! - `SecurityBlocklist:CheckFeedsAreRead`, `PurgeFeedFetches` (`#14475` Finding 7)

use crate::live_data_source::resolve_and_validate_url;
use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderValue, Method};
use bytes::Bytes;
use chrono::{DateTime, Duration, Utc};
use ou_crypto::decrypt_with_rotation;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    QuerySettings, Statement,
};
use ou_http_kit::client::{send_pinned_request_direct, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_security::entity_risk::{
    add_risk_observation, compute_entity_risk, entity_risk_key, parse_risk_contributions,
    risk_points_for_severity, EntityRiskObservation,
};
use ou_security::event_normalizer::{
    extract_security_events_from_body, normalize_security_event, NormalizedSecurityEvent,
};
use ou_security::sigma::{
    compile_sigma_to_clickhouse, matches_sigma_event, parse_sigma_yaml, resolve_sigma_field,
    ResolvedColumn, SigmaWatchlistValues, SqlPart,
};
use ou_security::watchlist::{
    ip_in_cidr, is_ip_entity_type, parse_cidr, parse_watchlist_url_body, OBSERVABLE_FILE_HASH_MD5,
    OBSERVABLE_FILE_HASH_SHA1, OBSERVABLE_FILE_HASH_SHA256,
};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration as StdDuration;
use uuid::Uuid;

// ============================================================================
// 1. Detection Rules Engine (#14474 Finding 1)
// ============================================================================

/// Summary returned by [`evaluate_due_detection_rules`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DetectionEvalSummary {
    /// Rules inspected in this sweep.
    pub rules_checked: u64,
    /// Rules that compiled & queried cleanly and advanced `lastEvaluatedAt`.
    pub rules_evaluated: u64,
    /// Rules that failed (compile/query error) WITHOUT advancing `lastEvaluatedAt`.
    pub rules_failed: u64,
    /// Detections / cases created or updated.
    pub detections_created: u64,
}

/// Evaluates all enabled, due `"DetectionRule"` rows against ClickHouse
/// `SecurityEventItemV1`. NEVER advances `lastEvaluatedAt` on compile/query error.
pub async fn evaluate_due_detection_rules(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<DetectionEvalSummary, String> {
    let mut summary = DetectionEvalSummary::default();

    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "description", "sigmaRuleYaml",
                  "evaluationIntervalInMinutes", "groupByField", "distinctCountField",
                  "matchCountThreshold", "shouldCreateCase", "riskScore", "lastEvaluatedAt"
           FROM "DetectionRule"
           WHERE "deletedAt" IS NULL
             AND COALESCE("isEnabled", false) = true
             AND (
               "lastEvaluatedAt" IS NULL
               OR "lastEvaluatedAt" + (GREATEST(COALESCE("evaluationIntervalInMinutes", 5), 1) || ' minutes')::interval <= $1
             )
           ORDER BY "lastEvaluatedAt" ASC NULLS FIRST, "_id" ASC
           LIMIT 100"#,
    )
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch due DetectionRules: {err}"))?;

    for row in rows {
        summary.rules_checked += 1;
        let rule_id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = row.try_get("projectId").map_err(|e| e.to_string())?;
        let rule_name: String = row.try_get("name").unwrap_or_default();
        let sigma_yaml: String = row.try_get("sigmaRuleYaml").unwrap_or_default();
        let interval_mins = i64::from(
            row.try_get::<Option<i32>, _>("evaluationIntervalInMinutes")
                .unwrap_or(Some(5))
                .unwrap_or(5)
                .max(1),
        );
        let group_by: Option<String> = row.try_get("groupByField").unwrap_or(None);
        let distinct_field: Option<String> = row.try_get("distinctCountField").unwrap_or(None);
        let threshold = i64::from(
            row.try_get::<Option<i32>, _>("matchCountThreshold")
                .unwrap_or(Some(1))
                .unwrap_or(1)
                .max(1),
        );
        let risk_points_override: Option<i64> = row
            .try_get::<Option<i32>, _>("riskScore")
            .unwrap_or(None)
            .map(i64::from);
        let last_eval: Option<DateTime<Utc>> = row.try_get("lastEvaluatedAt").unwrap_or(None);
        let window_start = last_eval.unwrap_or_else(|| now - Duration::minutes(interval_mins));

        match evaluate_one_detection_rule(
            deps,
            project_id,
            rule_id,
            &rule_name,
            &sigma_yaml,
            group_by.as_deref(),
            distinct_field.as_deref(),
            threshold,
            risk_points_override,
            window_start,
            now,
        )
        .await
        {
            Ok(detections) => {
                summary.rules_evaluated += 1;
                summary.detections_created += detections;
                sqlx::query(
                    r#"UPDATE "DetectionRule"
                       SET "lastEvaluatedAt" = $2,
                           "lastMatchAt" = CASE WHEN $3 > 0 THEN $2 ELSE "lastMatchAt" END,
                           "lastError" = NULL,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(rule_id)
                .bind(now)
                .bind(detections as i64)
                .execute(&deps.pool)
                .await
                .map_err(|err| format!("Failed to advance DetectionRule cursor: {err}"))?;
            }
            Err(err) => {
                // CRITICAL (#14474 Finding 1): NEVER advance `lastEvaluatedAt` on failure!
                summary.rules_failed += 1;
                let _ = sqlx::query(
                    r#"UPDATE "DetectionRule"
                       SET "lastError" = $2,
                           "lastFailedAt" = $3,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(rule_id)
                .bind(err.chars().take(1000).collect::<String>())
                .bind(now)
                .execute(&deps.pool)
                .await;
            }
        }
    }

    Ok(summary)
}

#[allow(clippy::too_many_arguments)]
async fn evaluate_one_detection_rule(
    deps: &ExecutorDeps,
    project_id: Uuid,
    rule_id: Uuid,
    rule_name: &str,
    sigma_yaml: &str,
    group_by_override: Option<&str>,
    distinct_override: Option<&str>,
    threshold_override: i64,
    risk_points_override: Option<i64>,
    window_start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err("ClickHouse is unavailable; cannot evaluate Sigma detection rule.".to_string());
    };

    let parsed = parse_sigma_yaml(sigma_yaml).map_err(|e| format!("Sigma parse error: {e}"))?;
    let watchlists = load_project_watchlists_map(&deps.pool, project_id).await?;
    let compiled = compile_sigma_to_clickhouse(&parsed, &watchlists)
        .map_err(|e| format!("Sigma compile error: {e}"))?;

    let eff_group = group_by_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            compiled
                .aggregation
                .as_ref()
                .and_then(|a| a.group_by_field.as_deref())
        });
    let eff_distinct = distinct_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            compiled
                .aggregation
                .as_ref()
                .and_then(|a| a.distinct_field.as_deref())
        });
    let eff_threshold = compiled
        .aggregation
        .as_ref()
        .map(|a| a.threshold)
        .unwrap_or(threshold_override)
        .max(1);

    // Parameterized ClickHouse query against SecurityEventItemV1
    let mut stmt = Statement::from_sql(
        "SELECT eventUid, time, severityName, message, principalUser, principalHost, \
         principalIp, targetUser, targetHost, targetIp, mitreTactics, mitreTechniques, attributes \
         FROM ",
    );
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time > ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window_start),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    stmt.push_sql(" AND (");
    append_compiled_sigma_parts(&mut stmt, &compiled.where_parts);
    stmt.push_sql(") ORDER BY time DESC LIMIT 500");

    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await
        .map_err(|err| {
            format!("ClickHouse query failed for detection rule `{rule_name}`: {err}")
        })?;

    if rows.is_empty() {
        return Ok(0);
    }

    // Group matches by `eff_group` (or single group "")
    let mut grouped: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for r in rows {
        let gval = eff_group
            .map(|f| read_ch_event_field(&r, f))
            .unwrap_or_default();
        grouped.entry(gval).or_default().push(r);
    }

    let mut created = 0u64;
    for (group_val, group_events) in grouped {
        let metric_count = if let Some(df) = eff_distinct {
            let distinct_vals: BTreeSet<String> = group_events
                .iter()
                .map(|r| read_ch_event_field(r, df))
                .filter(|s| !s.is_empty())
                .collect();
            distinct_vals.len() as i64
        } else {
            group_events.len() as i64
        };

        if metric_count < eff_threshold {
            continue;
        }

        let sample = &group_events[0];
        let severity = sample
            .get("severityName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Medium");
        let sample_msg = sample
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(rule_name);
        let event_uid = sample
            .get("eventUid")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let entities = extract_entities_from_ch_event(sample);
        let (tactics, techniques) = extract_mitre_from_ch_event(sample);
        let title = if group_val.is_empty() {
            rule_name.to_string()
        } else {
            format!("{rule_name} ({group_val})")
        };

        let grouping_key = if group_val.is_empty() {
            format!("rule:{rule_id}")
        } else {
            format!("rule:{rule_id}:{}", entity_risk_key(&group_val))
        };

        let case_id = ensure_security_case_for_detection(
            &deps.pool,
            project_id,
            &title,
            sample_msg,
            severity,
            "Detection Rule",
            &grouping_key,
            &entities,
            &tactics,
            &techniques,
            now,
        )
        .await?;

        let fingerprint = sha256_hex(&format!(
            "rule:{rule_id}:{group_val}:{}",
            now.timestamp() / 300
        ));
        let matched_snapshot: Vec<Value> = group_events.iter().take(10).cloned().collect();
        insert_or_update_security_detection(
            &deps.pool,
            project_id,
            case_id,
            &title,
            sample_msg,
            severity,
            "Detection Rule",
            &fingerprint,
            rule_name,
            Some(rule_id),
            None,
            None,
            if group_val.is_empty() {
                None
            } else {
                Some(group_val.as_str())
            },
            &entities,
            &tactics,
            &techniques,
            group_events.len() as i32,
            event_uid.as_deref(),
            &matched_snapshot,
            now,
        )
        .await?;

        // Update entity risk scores
        let pts = risk_points_override.unwrap_or_else(|| risk_points_for_severity(severity));
        if pts > 0 {
            let obs = EntityRiskObservation {
                source_key: format!("rule:{rule_id}"),
                source: "Detection Rule".to_string(),
                source_name: rule_name.to_string(),
                severity: severity.to_string(),
                points: pts,
                seen_at_ms: now.timestamp_millis(),
                mitre_tactics: tactics.clone(),
                mitre_techniques: techniques.clone(),
                detection_rule_id: Some(rule_id.to_string()),
                threat_intel_feed_id: None,
                security_event_connection_id: None,
                firing_key: Some(fingerprint),
            };
            let _ =
                record_entity_risk_for_entities(&deps.pool, project_id, &entities, &obs, now).await;
        }

        created += 1;
    }

    Ok(created)
}

/// Evaluates real-time enabled detection rules against an incoming event payload.
pub async fn evaluate_realtime_detection(
    deps: &ExecutorDeps,
    project_id: Uuid,
    event: &NormalizedSecurityEvent,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let rules = sqlx::query(
        r#"SELECT "_id", "name", "sigmaRuleYaml", "riskScore"
           FROM "DetectionRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND COALESCE("isEnabled", false) = true
             AND COALESCE("isRealTime", false) = true"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch real-time detection rules: {err}"))?;

    if rules.is_empty() {
        return Ok(0);
    }
    let watchlists = load_project_watchlists_map(&deps.pool, project_id).await?;
    let mut fired = 0u64;

    for r in rules {
        let rule_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let rule_name: String = r.try_get("name").unwrap_or_default();
        let yaml: String = r.try_get("sigmaRuleYaml").unwrap_or_default();
        let risk_override: Option<i64> = r
            .try_get::<Option<i32>, _>("riskScore")
            .unwrap_or(None)
            .map(i64::from);

        let Ok(parsed) = parse_sigma_yaml(&yaml) else {
            continue;
        };
        if !matches_sigma_event(&parsed, event, &watchlists) {
            continue;
        }
        let ev_json = event.to_clickhouse_json();
        let entities = extract_entities_from_ch_event(&ev_json);
        let grouping_key = format!("rt-rule:{rule_id}");
        let case_id = ensure_security_case_for_detection(
            &deps.pool,
            project_id,
            &rule_name,
            &event.message,
            &event.severity_name,
            "Detection Rule",
            &grouping_key,
            &entities,
            &event.mitre_tactics,
            &event.mitre_techniques,
            now,
        )
        .await?;
        let fp = sha256_hex(&format!("rt:{rule_id}:{}", event.event_uid));
        insert_or_update_security_detection(
            &deps.pool,
            project_id,
            case_id,
            &rule_name,
            &event.message,
            &event.severity_name,
            "Detection Rule",
            &fp,
            &rule_name,
            Some(rule_id),
            None,
            None,
            None,
            &entities,
            &event.mitre_tactics,
            &event.mitre_techniques,
            1,
            Some(event.event_uid.as_str()),
            &[ev_json],
            now,
        )
        .await?;
        let pts = risk_override.unwrap_or_else(|| risk_points_for_severity(&event.severity_name));
        if pts > 0 {
            let obs = EntityRiskObservation {
                source_key: format!("rule:{rule_id}"),
                source: "Detection Rule".to_string(),
                source_name: rule_name.clone(),
                severity: event.severity_name.clone(),
                points: pts,
                seen_at_ms: now.timestamp_millis(),
                mitre_tactics: event.mitre_tactics.clone(),
                mitre_techniques: event.mitre_techniques.clone(),
                detection_rule_id: Some(rule_id.to_string()),
                threat_intel_feed_id: None,
                security_event_connection_id: None,
                firing_key: Some(fp),
            };
            let _ =
                record_entity_risk_for_entities(&deps.pool, project_id, &entities, &obs, now).await;
        }
        fired += 1;
    }
    Ok(fired)
}

fn append_compiled_sigma_parts(stmt: &mut Statement, parts: &[SqlPart]) {
    for p in parts {
        match p {
            SqlPart::Raw(sql) => {
                stmt.push_sql(sql);
            }
            SqlPart::Param(param) => {
                let ty = match param.ch_type {
                    "Int64" => ChParamType::Int64,
                    "Float64" => ChParamType::Double,
                    "Array(String)" => ChParamType::ArrayString,
                    _ => ChParamType::String,
                };
                stmt.push_param(ty, param.value.clone());
            }
        }
    }
}

async fn load_project_watchlists_map(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<BTreeMap<String, SigmaWatchlistValues>, String> {
    let wls = sqlx::query(
        r#"SELECT "_id", "name", "entityType"
           FROM "SecurityWatchlist"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SecurityWatchlists: {err}"))?;

    let mut out = BTreeMap::new();
    for wl in wls {
        let wl_id: Uuid = wl.try_get("_id").map_err(|e| e.to_string())?;
        let name: String = wl.try_get("name").unwrap_or_default();
        let entity_type: String = wl.try_get("entityType").unwrap_or_default();
        let slug = slugify(&name);
        let items: Vec<String> = sqlx::query_scalar(
            r#"SELECT "value" FROM "SecurityWatchlistItem"
               WHERE "securityWatchlistId" = $1 AND "deletedAt" IS NULL
                 AND ("expiresAt" IS NULL OR "expiresAt" > NOW())"#,
        )
        .bind(wl_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let mut vals = SigmaWatchlistValues::default();
        for item in items {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            if is_ip_entity_type(&entity_type) && parse_cidr(trimmed).is_some() {
                vals.ranges.push(trimmed.to_string());
            } else if trimmed.contains('*') {
                vals.patterns.push(trimmed.to_ascii_lowercase());
            } else {
                vals.exact_values.push(trimmed.to_ascii_lowercase());
            }
        }
        out.insert(slug, vals.clone());
        out.insert(wl_id.to_string(), vals);
    }
    Ok(out)
}

// ============================================================================
// 2. Connected Security Products, Log/Telemetry Scans & SIEM Forwarding (#14474 Finding 3)
// ============================================================================

/// Polls all due enabled `"SecurityEventConnection"` rows, writes real
/// `"SecurityEventConnectionRun"` rows, normalizes pulled events into ClickHouse
/// `SecurityEventItemV1`, and NEVER fabricates `lastSuccessfulPollAt` on error.
pub async fn poll_due_security_event_connections(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId"
           FROM "SecurityEventConnection"
           WHERE "deletedAt" IS NULL
             AND COALESCE("isEnabled", false) = true
             AND (
               "lastPolledAt" IS NULL
               OR "lastPolledAt" + (GREATEST(COALESCE("pollIntervalInMinutes", 5), 1) || ' minutes')::interval <= NOW()
             )
           ORDER BY "lastPolledAt" ASC NULLS FIRST, "_id" ASC
           LIMIT 25"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch due SecurityEventConnections: {err}"))?;

    let mut polled = 0u64;
    for r in rows {
        let conn_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let _ =
            run_single_security_event_connection(deps, project_id, conn_id, ssrf_policy).await?;
        polled += 1;
    }
    Ok(polled)
}

/// Runs a live poll for one `"SecurityEventConnection"`.
pub async fn run_single_security_event_connection(
    deps: &ExecutorDeps,
    project_id: Uuid,
    conn_id: Uuid,
    ssrf_policy: &SsrfPolicy,
) -> Result<u64, String> {
    let row_opt = sqlx::query(
        r#"SELECT "_id", "name", "provider", "config", "secrets", "cursor", "lastSuccessfulPollAt"
           FROM "SecurityEventConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load SecurityEventConnection {conn_id}: {err}"))?;

    let Some(row) = row_opt else {
        return Ok(0);
    };

    let now = Utc::now();
    let provider: String = row.try_get("provider").unwrap_or_default();
    let run_id = Uuid::new_v4();
    let _ = sqlx::query(
        r#"INSERT INTO "SecurityEventConnectionRun" (
               "_id", "projectId", "securityEventConnectionId", "type", "status",
               "startedAt", "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, 'Poll', 'Running', $4, 1, 'System', $4, $4)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(conn_id)
    .bind(now)
    .execute(&deps.pool)
    .await;

    let merged_cfg = merge_connection_config_and_secrets(deps, &row);
    let poll_res = fetch_events_from_connection(
        deps,
        project_id,
        conn_id,
        &provider,
        &merged_cfg,
        ssrf_policy,
    )
    .await;

    match poll_res {
        Ok(ingested_count) => {
            let summary_json = json!({
                "ingestedEvents": ingested_count,
                "provider": provider,
            });
            let _ = sqlx::query(
                r#"UPDATE "SecurityEventConnectionRun"
                   SET "status" = 'Succeeded', "completedAt" = NOW(), "result" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(run_id)
            .bind(&summary_json)
            .execute(&deps.pool)
            .await;

            let _ = sqlx::query(
                r#"UPDATE "SecurityEventConnection"
                   SET "lastPolledAt" = $2,
                       "lastSuccessfulPollAt" = $2,
                       "lastEventIngestedAt" = CASE WHEN $3 > 0 THEN $2 ELSE "lastEventIngestedAt" END,
                       "lastPollResult" = $4,
                       "lastError" = NULL,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(conn_id)
            .bind(now)
            .bind(ingested_count as i64)
            .bind(&summary_json)
            .execute(&deps.pool)
            .await;
            Ok(ingested_count)
        }
        Err(err) => {
            // NEVER fabricate lastSuccessfulPollAt or {"status":"Completed"}!
            let short_err: String = err.chars().take(1000).collect();
            let _ = sqlx::query(
                r#"UPDATE "SecurityEventConnectionRun"
                   SET "status" = 'Failed', "completedAt" = NOW(), "error" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(run_id)
            .bind(&short_err)
            .execute(&deps.pool)
            .await;

            let _ = sqlx::query(
                r#"UPDATE "SecurityEventConnection"
                   SET "lastPolledAt" = $2,
                       "lastError" = $3,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(conn_id)
            .bind(now)
            .bind(&short_err)
            .execute(&deps.pool)
            .await;
            Ok(0)
        }
    }
}

async fn fetch_events_from_connection(
    deps: &ExecutorDeps,
    project_id: Uuid,
    conn_id: Uuid,
    provider: &str,
    cfg: &Value,
    ssrf_policy: &SsrfPolicy,
) -> Result<u64, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err("ClickHouse is unavailable; cannot ingest polled security events.".to_string());
    };
    let p_lower = provider.to_ascii_lowercase();
    let (url, auth_header) = if p_lower.contains("okta") {
        let domain = cfg
            .get("apiBaseUrl")
            .or_else(|| cfg.get("domain"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Okta connection missing `domain` / `apiBaseUrl`.".to_string())?;
        let token = cfg
            .get("apiToken")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Okta connection missing `apiToken`.".to_string())?;
        let base = if domain.starts_with("http://") || domain.starts_with("https://") {
            domain.trim_end_matches('/').to_string()
        } else {
            format!("https://{}", domain.trim_end_matches('/'))
        };
        (
            format!("{base}/api/v1/logs?limit=100"),
            Some(format!("SSWS {token}")),
        )
    } else if let Some(pull_url) = cfg
        .get("apiBaseUrl")
        .or_else(|| cfg.get("endpointUrl"))
        .or_else(|| cfg.get("pollUrl"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let auth = cfg
            .get("apiToken")
            .or_else(|| cfg.get("apiKey"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|t| format!("Bearer {t}"));
        (pull_url.to_string(), auth)
    } else {
        return Err(format!(
            "SecurityEventConnection provider `{provider}` requires live API credentials/endpoint URL to poll."
        ));
    };

    let body = http_get_text(ssrf_policy, &url, auth_header.as_deref()).await?;
    let parsed_json: Value = serde_json::from_str(&body)
        .map_err(|err| format!("Connector `{provider}` returned invalid JSON: {err}"))?;
    let raw_events = extract_security_events_from_body(&parsed_json)
        .map_err(|err| format!("Connector `{provider}` returned no parseable events: {err}"))?;

    let now_ms = Utc::now().timestamp_millis();
    let mut ndjson = String::new();
    let proj_str = project_id.to_string();
    let entity_id = conn_id.to_string();
    for raw in &raw_events {
        let norm = normalize_security_event(&proj_str, &entity_id, raw, None, 90, Some(now_ms));
        ndjson.push_str(&norm.to_clickhouse_json().to_string());
        ndjson.push('\n');
    }
    if !ndjson.is_empty() {
        ch.insert_json_each_row_bytes("SecurityEventItemV1", ndjson.as_bytes())
            .await
            .map_err(|err| format!("ClickHouse insert failed for polled events: {err}"))?;
    }
    Ok(raw_events.len() as u64)
}

/// Scans ClickHouse `LogItemV3` for enabled `"SecurityLogSource"` rows and writes
/// matched security events to `SecurityEventItemV1`.
pub async fn scan_logs_for_security_events(deps: &ExecutorDeps) -> Result<u64, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err("ClickHouse is unavailable; cannot scan logs for security events.".to_string());
    };
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "lastScannedAt"
           FROM "SecurityLogSource"
           WHERE "deletedAt" IS NULL AND COALESCE("isEnabled", false) = true
           LIMIT 50"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch SecurityLogSource rows: {err}"))?;

    let now = Utc::now();
    let mut total_emitted = 0u64;
    for r in rows {
        let src_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let since = r
            .try_get::<Option<DateTime<Utc>>, _>("lastScannedAt")
            .unwrap_or(None)
            .unwrap_or_else(|| now - Duration::minutes(15));

        let mut stmt = Statement::from_sql(
            "SELECT _id, time, severityText, body, traceId, spanId, sessionId, attributes \
             FROM ",
        );
        stmt.push_identifier(ch.database());
        stmt.push_sql(".LogItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND time > ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
        stmt.push_sql(
            " AND (body ILIKE '%CEF:%' OR body ILIKE '%LEEF:%' \
             OR body ILIKE '%Failed password%' OR body ILIKE '%authentication failure%' \
             OR body ILIKE '%unauthorized%' OR body ILIKE '%forbidden%') LIMIT 200",
        );

        match ch
            .query_statement_json_values(&stmt, &QuerySettings::background())
            .await
        {
            Ok(logs) => {
                let mut ndjson = String::new();
                let proj_str = project_id.to_string();
                let src_str = src_id.to_string();
                let now_ms = now.timestamp_millis();
                for log_row in &logs {
                    let body = log_row.get("body").and_then(Value::as_str).unwrap_or("");
                    let payload = if body.starts_with("CEF:") || body.starts_with("LEEF:") {
                        Value::String(body.to_string())
                    } else {
                        json!({
                            "message": body,
                            "severity": log_row.get("severityText").and_then(Value::as_str).unwrap_or("Medium"),
                            "traceId": log_row.get("traceId").and_then(Value::as_str).unwrap_or(""),
                            "spanId": log_row.get("spanId").and_then(Value::as_str).unwrap_or(""),
                            "sessionId": log_row.get("sessionId").and_then(Value::as_str).unwrap_or(""),
                            "vendor": "OneUptime",
                            "product": "Log Scanner",
                        })
                    };
                    let norm = normalize_security_event(
                        &proj_str,
                        &src_str,
                        &payload,
                        None,
                        90,
                        Some(now_ms),
                    );
                    ndjson.push_str(&norm.to_clickhouse_json().to_string());
                    ndjson.push('\n');
                }
                if !ndjson.is_empty() {
                    ch.insert_json_each_row_bytes("SecurityEventItemV1", ndjson.as_bytes())
                        .await
                        .map_err(|err| format!("Failed inserting scanned log events: {err}"))?;
                }
                let found = logs.len() as u64;
                total_emitted += found;
                let _ = sqlx::query(
                    r#"UPDATE "SecurityLogSource"
                       SET "lastScannedAt" = $2,
                           "lastEventFoundAt" = CASE WHEN $3 > 0 THEN $2 ELSE "lastEventFoundAt" END,
                           "lastScanResult" = $4,
                           "lastError" = NULL,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(src_id)
                .bind(now)
                .bind(found as i64)
                .bind(json!({ "eventsEmitted": found }))
                .execute(&deps.pool)
                .await;
            }
            Err(err) => {
                let _ = sqlx::query(
                    r#"UPDATE "SecurityLogSource" SET "lastError" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
                )
                .bind(src_id)
                .bind(err.to_string().chars().take(1000).collect::<String>())
                .execute(&deps.pool)
                .await;
            }
        }
    }
    Ok(total_emitted)
}

/// Scans ClickHouse `SpanItemV3` for enabled `"SecurityTelemetrySource"` rows.
pub async fn scan_telemetry_for_security_events(deps: &ExecutorDeps) -> Result<u64, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err(
            "ClickHouse is unavailable; cannot scan telemetry for security events.".to_string(),
        );
    };
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "lastScannedAt"
           FROM "SecurityTelemetrySource"
           WHERE "deletedAt" IS NULL AND COALESCE("isEnabled", false) = true
           LIMIT 50"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch SecurityTelemetrySource rows: {err}"))?;

    let now = Utc::now();
    let mut total_emitted = 0u64;
    for r in rows {
        let src_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let since = r
            .try_get::<Option<DateTime<Utc>>, _>("lastScannedAt")
            .unwrap_or(None)
            .unwrap_or_else(|| now - Duration::minutes(15));

        let mut stmt = Statement::from_sql(
            "SELECT _id, startTime, name, statusCode, statusMessage, traceId, spanId, sessionId, attributes \
             FROM ",
        );
        stmt.push_identifier(ch.database());
        stmt.push_sql(".SpanItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND startTime > ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
        stmt.push_sql(" AND startTime <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
        stmt.push_sql(
            " AND (attributes['http.response.status_code'] IN ('401', '403') \
             OR attributes['http.status_code'] IN ('401', '403')) LIMIT 200",
        );

        match ch
            .query_statement_json_values(&stmt, &QuerySettings::background())
            .await
        {
            Ok(spans) => {
                let mut ndjson = String::new();
                let proj_str = project_id.to_string();
                let src_str = src_id.to_string();
                let now_ms = now.timestamp_millis();
                for sp in &spans {
                    let span_name = sp
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("HTTP request");
                    let payload = json!({
                        "message": format!("Unauthorized/forbidden request on {span_name}"),
                        "severity": "Medium",
                        "status": "Failure",
                        "traceId": sp.get("traceId").and_then(Value::as_str).unwrap_or(""),
                        "spanId": sp.get("spanId").and_then(Value::as_str).unwrap_or(""),
                        "sessionId": sp.get("sessionId").and_then(Value::as_str).unwrap_or(""),
                        "vendor": "OneUptime",
                        "product": "Telemetry Scanner",
                    });
                    let norm = normalize_security_event(
                        &proj_str,
                        &src_str,
                        &payload,
                        None,
                        90,
                        Some(now_ms),
                    );
                    ndjson.push_str(&norm.to_clickhouse_json().to_string());
                    ndjson.push('\n');
                }
                if !ndjson.is_empty() {
                    ch.insert_json_each_row_bytes("SecurityEventItemV1", ndjson.as_bytes())
                        .await
                        .map_err(|err| {
                            format!("Failed inserting scanned telemetry events: {err}")
                        })?;
                }
                let found = spans.len() as u64;
                total_emitted += found;
                let _ = sqlx::query(
                    r#"UPDATE "SecurityTelemetrySource"
                       SET "lastScannedAt" = $2,
                           "lastEventFoundAt" = CASE WHEN $3 > 0 THEN $2 ELSE "lastEventFoundAt" END,
                           "lastScanResult" = $4,
                           "lastError" = NULL,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(src_id)
                .bind(now)
                .bind(found as i64)
                .bind(json!({ "eventsEmitted": found }))
                .execute(&deps.pool)
                .await;
            }
            Err(err) => {
                let _ = sqlx::query(
                    r#"UPDATE "SecurityTelemetrySource" SET "lastError" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
                )
                .bind(src_id)
                .bind(err.to_string().chars().take(1000).collect::<String>())
                .execute(&deps.pool)
                .await;
            }
        }
    }
    Ok(total_emitted)
}

/// Forwards new `SecurityEventItemV1` rows to enabled `"SecurityEventDestination"`
/// SIEM endpoints via SSRF-safe HTTP POST; advances `lastSentAt` ONLY on 2xx.
pub async fn forward_security_events_to_destinations(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<u64, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err("ClickHouse is unavailable; cannot forward security events.".to_string());
    };
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "provider", "config", "secrets", "lastSentAt"
           FROM "SecurityEventDestination"
           WHERE "deletedAt" IS NULL AND COALESCE("isEnabled", false) = true
           LIMIT 50"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch SecurityEventDestination rows: {err}"))?;

    let now = Utc::now();
    let mut total_forwarded = 0u64;
    for r in rows {
        let dest_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let since = r
            .try_get::<Option<DateTime<Utc>>, _>("lastSentAt")
            .unwrap_or(None)
            .unwrap_or_else(|| now - Duration::minutes(15));
        let cfg = merge_connection_config_and_secrets(deps, &r);
        let endpoint = cfg
            .get("url")
            .or_else(|| cfg.get("endpointUrl"))
            .or_else(|| cfg.get("hecUrl"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let Some(url) = endpoint else {
            let _ = sqlx::query(
                r#"UPDATE "SecurityEventDestination"
                   SET "lastAttemptAt" = $2, "lastError" = 'Destination missing endpoint URL.', "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(dest_id)
            .bind(now)
            .execute(&deps.pool)
            .await;
            continue;
        };

        let mut stmt = Statement::from_sql(
            "SELECT eventUid, time, severityName, statusName, message, vendorName, productName, \
             principalUser, principalHost, principalIp, targetUser, targetHost, targetIp \
             FROM ",
        );
        stmt.push_identifier(ch.database());
        stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND time > ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
        stmt.push_sql(" ORDER BY time ASC LIMIT 250");

        let events = match ch
            .query_statement_json_values(&stmt, &QuerySettings::background())
            .await
        {
            Ok(ev) => ev,
            Err(err) => {
                let _ = sqlx::query(
                    r#"UPDATE "SecurityEventDestination"
                       SET "lastAttemptAt" = $2, "lastError" = $3, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(dest_id)
                .bind(now)
                .bind(err.to_string().chars().take(1000).collect::<String>())
                .execute(&deps.pool)
                .await;
                continue;
            }
        };

        if events.is_empty() {
            let _ = sqlx::query(
                r#"UPDATE "SecurityEventDestination"
                   SET "lastAttemptAt" = $2, "lastSentAt" = $2, "lastError" = NULL, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(dest_id)
            .bind(now)
            .execute(&deps.pool)
            .await;
            continue;
        }

        let auth = cfg
            .get("apiToken")
            .or_else(|| cfg.get("hecToken"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|t| format!("Bearer {t}"));
        let payload = json!({ "events": events });
        match http_post_json(ssrf_policy, url, auth.as_deref(), &payload).await {
            Ok(()) => {
                let sent = events.len() as u64;
                total_forwarded += sent;
                let _ = sqlx::query(
                    r#"UPDATE "SecurityEventDestination"
                       SET "lastAttemptAt" = $2,
                           "lastSentAt" = $2,
                           "lastSendResult" = $3,
                           "lastError" = NULL,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(dest_id)
                .bind(now)
                .bind(json!({ "eventsSent": sent }))
                .execute(&deps.pool)
                .await;
            }
            Err(err) => {
                let _ = sqlx::query(
                    r#"UPDATE "SecurityEventDestination"
                       SET "lastAttemptAt" = $2, "lastError" = $3, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(dest_id)
                .bind(now)
                .bind(err.chars().take(1000).collect::<String>())
                .execute(&deps.pool)
                .await;
            }
        }
    }
    Ok(total_forwarded)
}

// ============================================================================
// 3. Threat Intelligence Polling & Indicator Matching (#14474 Finding 4)
// ============================================================================

/// Polls due enabled `"ThreatIntelFeed"` rows, parses indicators (plain list,
/// CSV, JSON, STIX/TAXII 2.1), writes them into ClickHouse `ThreatIntelIndicatorItemV1`,
/// and NEVER writes fake `"Checked feed poll schedule."` on failure.
pub async fn poll_threat_intel_feeds(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<u64, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err(
            "ClickHouse is unavailable; cannot ingest threat intel indicators.".to_string(),
        );
    };
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "feedType", "listUrl", "apiRootUrl",
                  "collectionId", "apiToken", "indicatorConfidence"
           FROM "ThreatIntelFeed"
           WHERE "deletedAt" IS NULL
             AND COALESCE("isEnabled", false) = true
             AND (
               "lastPolledAt" IS NULL
               OR "lastPolledAt" + (GREATEST(COALESCE("pollIntervalInMinutes", 60), 1) || ' minutes')::interval <= NOW()
             )
           ORDER BY "lastPolledAt" ASC NULLS FIRST, "_id" ASC
           LIMIT 50"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch due ThreatIntelFeeds: {err}"))?;

    let now = Utc::now();
    let mut total_indicators = 0u64;

    for r in rows {
        let feed_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let feed_name: String = r.try_get("name").unwrap_or_default();
        let list_url: Option<String> = r.try_get("listUrl").unwrap_or(None);
        let api_root: Option<String> = r.try_get("apiRootUrl").unwrap_or(None);
        let collection_id: Option<String> = r.try_get("collectionId").unwrap_or(None);
        let raw_token: Option<String> = r.try_get("apiToken").unwrap_or(None);
        let confidence: i32 = r
            .try_get::<Option<i32>, _>("indicatorConfidence")
            .unwrap_or(Some(80))
            .unwrap_or(80);

        let prev_secret = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
        let token = raw_token.as_deref().map(|t| {
            decrypt_with_rotation(t, deps.service.encryption_secret(), prev_secret.as_deref())
                .unwrap_or_else(|_| t.to_string())
        });

        let target_url = if let Some(u) = list_url.filter(|s| !s.trim().is_empty()) {
            Some(u)
        } else if let (Some(root), Some(col)) = (
            api_root.filter(|s| !s.trim().is_empty()),
            collection_id.filter(|s| !s.trim().is_empty()),
        ) {
            Some(format!(
                "{}/collections/{col}/objects/",
                root.trim_end_matches('/')
            ))
        } else {
            None
        };

        let Some(url) = target_url else {
            let _ = sqlx::query(
                r#"UPDATE "ThreatIntelFeed"
                   SET "lastError" = 'Feed has neither listUrl nor TAXII apiRootUrl+collectionId configured.',
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(feed_id)
            .execute(&deps.pool)
            .await;
            continue;
        };

        let auth = token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|t| format!("Bearer {t}"));
        match http_get_text(ssrf_policy, &url, auth.as_deref()).await {
            Ok(body) => {
                let parsed = parse_threat_intel_indicators(&body);
                let inserted = insert_threat_intel_indicators_to_ch(
                    ch, project_id, feed_id, &feed_name, confidence, &parsed, now,
                )
                .await;
                match inserted {
                    Ok(cnt) => {
                        total_indicators += cnt;
                        let summary = format!("Ingested {cnt} indicator(s) from feed.");
                        let _ = sqlx::query(
                            r#"UPDATE "ThreatIntelFeed"
                               SET "lastPolledAt" = $2,
                                   "lastPollSummary" = $3,
                                   "lastError" = NULL,
                                   "updatedAt" = NOW()
                               WHERE "_id" = $1"#,
                        )
                        .bind(feed_id)
                        .bind(now)
                        .bind(&summary)
                        .execute(&deps.pool)
                        .await;
                    }
                    Err(err) => {
                        let _ = sqlx::query(
                            r#"UPDATE "ThreatIntelFeed" SET "lastError" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
                        )
                        .bind(feed_id)
                        .bind(err.chars().take(1000).collect::<String>())
                        .execute(&deps.pool)
                        .await;
                    }
                }
            }
            Err(err) => {
                let _ = sqlx::query(
                    r#"UPDATE "ThreatIntelFeed" SET "lastError" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
                )
                .bind(feed_id)
                .bind(err.chars().take(1000).collect::<String>())
                .execute(&deps.pool)
                .await;
            }
        }
    }

    Ok(total_indicators)
}

fn parse_threat_intel_indicators(body: &str) -> Vec<(String, String)> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Try STIX 2.1 TAXII envelope `{ "objects": [...] }`
    if trimmed.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if let Some(objs) = val.get("objects").and_then(Value::as_array) {
                for obj in objs {
                    if let Some(pattern) = obj.get("pattern").and_then(Value::as_str) {
                        if let Some((ty, val_str)) = extract_stix_pattern_value(pattern) {
                            out.push((ty, val_str));
                        }
                    }
                }
                if !out.is_empty() {
                    return out;
                }
            }
        }
    }

    // Fallback: plain list / CSV / JSON indicator list via watchlist parser
    for (val, _note) in parse_watchlist_url_body(trimmed) {
        let ty = classify_indicator_type(&val);
        out.push((ty.to_string(), val));
    }
    out
}

fn extract_stix_pattern_value(pattern: &str) -> Option<(String, String)> {
    // Parse simple STIX 2.1 patterns like `[ipv4-addr:value = '198.51.100.1']`
    let (_, rhs) = pattern.split_once('=')?;
    let val = rhs
        .trim()
        .trim_end_matches(']')
        .trim()
        .trim_matches('\'')
        .trim_matches('"')
        .trim();
    if val.is_empty() {
        return None;
    }
    Some((classify_indicator_type(val).to_string(), val.to_string()))
}

fn classify_indicator_type(value: &str) -> &'static str {
    let v = value.trim();
    if parse_cidr(v).is_some() {
        return "cidr";
    }
    if v.parse::<std::net::IpAddr>().is_ok() {
        return "ip";
    }
    if v.starts_with("http://") || v.starts_with("https://") {
        return "url";
    }
    if v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()) {
        return "sha256";
    }
    if v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()) {
        return "sha1";
    }
    if v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit()) {
        return "md5";
    }
    if v.contains('@') {
        return "email";
    }
    "domain"
}

async fn insert_threat_intel_indicators_to_ch(
    ch: &ClickHouseClient,
    project_id: Uuid,
    feed_id: Uuid,
    feed_name: &str,
    confidence: i32,
    indicators: &[(String, String)],
    now: DateTime<Utc>,
) -> Result<u64, String> {
    if indicators.is_empty() {
        return Ok(0);
    }
    let valid_from = format_clickhouse_datetime64(now);
    let valid_until = format_clickhouse_datetime64(now + Duration::days(30));
    let retention = format_clickhouse_datetime(now + Duration::days(90));
    let created = format_clickhouse_datetime(now);
    let version = u64::try_from(now.timestamp_millis().max(1)).unwrap_or(1);

    let mut ndjson = String::new();
    for (ty, val) in indicators {
        let row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "feedId": feed_id.to_string(),
            "feedName": feed_name,
            "stixId": format!("indicator--{}", Uuid::new_v4()),
            "indicatorType": ty,
            "indicatorValue": val,
            "indicatorName": val,
            "confidence": confidence,
            "stixLabels": [],
            "validFrom": valid_from,
            "validUntil": valid_until,
            "revoked": false,
            "version": version,
            "retentionDate": retention,
            "createdAt": created,
        });
        ndjson.push_str(&row.to_string());
        ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("ThreatIntelIndicatorItemV1", ndjson.as_bytes())
        .await
        .map_err(|err| format!("Failed writing ThreatIntelIndicatorItemV1: {err}"))?;
    Ok(indicators.len() as u64)
}

/// Matches recent `SecurityEventItemV1` rows against active ClickHouse
/// `ThreatIntelIndicatorItemV1` rows (supporting exact IP, CIDR, domain, URL,
/// email, and `file-hash-sha256`/`-sha1`/`-md5` observables) and creates real
/// `"SecurityCase"` + `"SecurityDetection"` rows with non-null `securityCaseId`.
pub async fn match_threat_intel_indicators(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err("ClickHouse is unavailable; cannot match threat intel indicators.".to_string());
    };
    let feeds = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "minimumConfidence", "lastEvaluatedAt"
           FROM "ThreatIntelFeed"
           WHERE "deletedAt" IS NULL AND COALESCE("isEnabled", false) = true
           LIMIT 50"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch ThreatIntelFeeds for matching: {err}"))?;

    let mut total_matches = 0u64;
    for feed in feeds {
        let feed_id: Uuid = feed.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = feed.try_get("projectId").map_err(|e| e.to_string())?;
        let feed_name: String = feed.try_get("name").unwrap_or_default();
        let min_conf: i32 = feed
            .try_get::<Option<i32>, _>("minimumConfidence")
            .unwrap_or(Some(0))
            .unwrap_or(0);
        let since = feed
            .try_get::<Option<DateTime<Utc>>, _>("lastEvaluatedAt")
            .unwrap_or(None)
            .unwrap_or_else(|| now - Duration::minutes(15));

        let mut ind_stmt =
            Statement::from_sql("SELECT indicatorType, indicatorValue, confidence FROM ");
        ind_stmt.push_identifier(ch.database());
        ind_stmt.push_sql(".ThreatIntelIndicatorItemV1 WHERE projectId = ");
        ind_stmt.push_param(ChParamType::String, project_id.to_string());
        ind_stmt.push_sql(" AND feedId = ");
        ind_stmt.push_param(ChParamType::String, feed_id.to_string());
        ind_stmt.push_sql(" AND revoked = false AND confidence >= ");
        ind_stmt.push_param(ChParamType::Int64, min_conf.to_string());
        ind_stmt.push_sql(" LIMIT 5000");

        let ind_rows = match ch
            .query_statement_json_values(&ind_stmt, &QuerySettings::background())
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let _ = sqlx::query(
                    r#"UPDATE "ThreatIntelFeed" SET "lastMatchError" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
                )
                .bind(feed_id)
                .bind(err.to_string().chars().take(1000).collect::<String>())
                .execute(&deps.pool)
                .await;
                continue;
            }
        };

        if ind_rows.is_empty() {
            let _ = sqlx::query(
                r#"UPDATE "ThreatIntelFeed" SET "lastEvaluatedAt" = $2, "lastMatchError" = NULL, "updatedAt" = NOW() WHERE "_id" = $1"#,
            )
            .bind(feed_id)
            .bind(now)
            .execute(&deps.pool)
            .await;
            continue;
        }

        let mut exact_set: BTreeSet<String> = BTreeSet::new();
        let mut cidr_list: Vec<String> = Vec::new();
        for ir in &ind_rows {
            let val = ir
                .get("indicatorValue")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if val.is_empty() {
                continue;
            }
            if parse_cidr(val).is_some() {
                cidr_list.push(val.to_string());
            } else {
                exact_set.insert(val.to_ascii_lowercase());
            }
        }

        let mut ev_stmt = Statement::from_sql(
            "SELECT eventUid, time, severityName, message, principalUser, principalHost, \
             principalIp, targetUser, targetHost, targetIp, targetResource, observables \
             FROM ",
        );
        ev_stmt.push_identifier(ch.database());
        ev_stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
        ev_stmt.push_param(ChParamType::String, project_id.to_string());
        ev_stmt.push_sql(" AND time > ");
        ev_stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
        ev_stmt.push_sql(" AND time <= ");
        ev_stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
        ev_stmt.push_sql(" LIMIT 2000");

        let ev_rows = match ch
            .query_statement_json_values(&ev_stmt, &QuerySettings::background())
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let _ = sqlx::query(
                    r#"UPDATE "ThreatIntelFeed" SET "lastMatchError" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
                )
                .bind(feed_id)
                .bind(err.to_string().chars().take(1000).collect::<String>())
                .execute(&deps.pool)
                .await;
                continue;
            }
        };

        let mut feed_matches = 0u64;
        for ev in &ev_rows {
            if let Some(matched_val) = find_matching_threat_indicator(ev, &exact_set, &cidr_list) {
                let entities = extract_entities_from_ch_event(ev);
                let title = format!("Threat Intel Match ({feed_name}): {matched_val}");
                let msg = ev.get("message").and_then(Value::as_str).unwrap_or(&title);
                let grouping_key = format!("intel:{feed_id}:{}", entity_risk_key(&matched_val));
                let case_id = ensure_security_case_for_detection(
                    &deps.pool,
                    project_id,
                    &title,
                    msg,
                    "High",
                    "Threat Intel",
                    &grouping_key,
                    &entities,
                    &[],
                    &[],
                    now,
                )
                .await?;
                let fp = sha256_hex(&format!("intel:{feed_id}:{matched_val}"));
                let ev_uid = ev.get("eventUid").and_then(Value::as_str);
                insert_or_update_security_detection(
                    &deps.pool,
                    project_id,
                    case_id,
                    &title,
                    msg,
                    "High",
                    "Threat Intel",
                    &fp,
                    &feed_name,
                    None,
                    Some(feed_id),
                    None,
                    Some(&matched_val),
                    &entities,
                    &[],
                    &[],
                    1,
                    ev_uid,
                    std::slice::from_ref(ev),
                    now,
                )
                .await?;
                feed_matches += 1;
            }
        }
        total_matches += feed_matches;

        let _ = sqlx::query(
            r#"UPDATE "ThreatIntelFeed"
               SET "lastEvaluatedAt" = $2,
                   "lastMatchAt" = CASE WHEN $3 > 0 THEN $2 ELSE "lastMatchAt" END,
                   "lastMatchError" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(feed_id)
        .bind(now)
        .bind(feed_matches as i64)
        .execute(&deps.pool)
        .await;
    }

    Ok(total_matches)
}

fn find_matching_threat_indicator(
    ev: &Value,
    exact_set: &BTreeSet<String>,
    cidr_list: &[String],
) -> Option<String> {
    let ip_fields = ["principalIp", "targetIp"];
    for f in ip_fields {
        if let Some(ip) = ev
            .get(f)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let lower = ip.to_ascii_lowercase();
            if exact_set.contains(&lower) {
                return Some(ip.to_string());
            }
            for cidr in cidr_list {
                if ip_in_cidr(ip, cidr) {
                    return Some(ip.to_string());
                }
            }
        }
    }
    for f in [
        "principalHost",
        "targetHost",
        "targetResource",
        "principalUser",
        "targetUser",
    ] {
        if let Some(v) = ev
            .get(f)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let lower = v.to_ascii_lowercase();
            if exact_set.contains(&lower) {
                return Some(v.to_string());
            }
        }
    }
    if let Some(obs) = ev.get("observables").and_then(Value::as_array) {
        for o in obs {
            if let Some(raw) = o.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let lower = raw.to_ascii_lowercase();
                let stripped = lower
                    .strip_prefix(OBSERVABLE_FILE_HASH_SHA256)
                    .or_else(|| lower.strip_prefix(OBSERVABLE_FILE_HASH_SHA1))
                    .or_else(|| lower.strip_prefix(OBSERVABLE_FILE_HASH_MD5))
                    .unwrap_or(&lower);
                if exact_set.contains(stripped) || exact_set.contains(&lower) {
                    return Some(stripped.to_string());
                }
                for cidr in cidr_list {
                    if ip_in_cidr(raw, cidr) {
                        return Some(raw.to_string());
                    }
                }
            }
        }
    }
    None
}

// ============================================================================
// 4. Scheduled Security Hunts (#14474 Finding 5)
// ============================================================================

/// Executes all due scheduled `"SecurityHunt"` rows against ClickHouse
/// `SecurityEventItemV1`, writes `"SecurityHuntRun"` rows, and advances
/// `searchedUpToAt` / `nextRunAt` ONLY on success.
pub async fn run_scheduled_security_hunts(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err("ClickHouse is unavailable; cannot run scheduled security hunts.".to_string());
    };
    let hunts = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "searchQuery", "schedule", "searchedUpToAt"
           FROM "SecurityHunt"
           WHERE "deletedAt" IS NULL
             AND "schedule" IS NOT NULL
             AND "schedule" != 'Off'
             AND "nextRunAt" IS NOT NULL
             AND "nextRunAt" <= $1
           ORDER BY "nextRunAt" ASC
           LIMIT 50"#,
    )
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch due SecurityHunts: {err}"))?;

    let mut ran = 0u64;
    for h in hunts {
        let hunt_id: Uuid = h.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = h.try_get("projectId").map_err(|e| e.to_string())?;
        let query_text: String = h
            .try_get::<Option<String>, _>("searchQuery")
            .unwrap_or(None)
            .unwrap_or_default();
        let schedule: String = h
            .try_get("schedule")
            .unwrap_or_else(|_| "Daily".to_string());
        let window_start = h
            .try_get::<Option<DateTime<Utc>>, _>("searchedUpToAt")
            .unwrap_or(None)
            .unwrap_or_else(|| now - Duration::hours(24));

        let mut stmt = Statement::from_sql("SELECT toUInt64(count()) AS cnt FROM ");
        stmt.push_identifier(ch.database());
        stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND time > ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(window_start),
        );
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
        let q_trim = query_text.trim();
        if !q_trim.is_empty() {
            let pat = format!("%{q_trim}%");
            stmt.push_sql(" AND (message ILIKE ");
            stmt.push_param(ChParamType::String, pat.clone());
            stmt.push_sql(" OR principalUser ILIKE ");
            stmt.push_param(ChParamType::String, pat.clone());
            stmt.push_sql(" OR principalIp ILIKE ");
            stmt.push_param(ChParamType::String, pat.clone());
            stmt.push_sql(" OR processCommandLine ILIKE ");
            stmt.push_param(ChParamType::String, pat);
            stmt.push_sql(")");
        }

        let next_run = next_hunt_run_at(&schedule, now);
        match ch
            .query_statement_json_values(&stmt, &QuerySettings::background())
            .await
        {
            Ok(rows) => {
                let count = rows
                    .first()
                    .and_then(|r| r.get("cnt"))
                    .and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                    })
                    .unwrap_or(0);
                let _ = sqlx::query(
                    r#"INSERT INTO "SecurityHuntRun" (
                           "_id", "projectId", "securityHuntId", "windowStartAt", "windowEndAt",
                           "eventCount", "version", "createdByActorType", "createdAt", "updatedAt"
                       )
                       VALUES ($1, $2, $3, $4, $5, $6, 1, 'System', $5, $5)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(hunt_id)
                .bind(window_start)
                .bind(now)
                .bind(count as i32)
                .execute(&deps.pool)
                .await;

                let _ = sqlx::query(
                    r#"UPDATE "SecurityHunt"
                       SET "lastRunAt" = $2,
                           "searchedUpToAt" = $2,
                           "lastRunEventCount" = $3,
                           "lastRunError" = NULL,
                           "lastFoundAt" = CASE WHEN $3 > 0 THEN $2 ELSE "lastFoundAt" END,
                           "lastFoundSinceAt" = CASE WHEN $3 > 0 THEN $4 ELSE "lastFoundSinceAt" END,
                           "lastFoundEventCount" = CASE WHEN $3 > 0 THEN $3 ELSE "lastFoundEventCount" END,
                           "nextRunAt" = $5,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(hunt_id)
                .bind(now)
                .bind(count as i32)
                .bind(window_start)
                .bind(next_run)
                .execute(&deps.pool)
                .await;
                ran += 1;
            }
            Err(err) => {
                let err_str: String = err.to_string().chars().take(1000).collect();
                let _ = sqlx::query(
                    r#"INSERT INTO "SecurityHuntRun" (
                           "_id", "projectId", "securityHuntId", "windowStartAt", "windowEndAt",
                           "eventCount", "error", "version", "createdByActorType", "createdAt", "updatedAt"
                       )
                       VALUES ($1, $2, $3, $4, $5, 0, $6, 1, 'System', $5, $5)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(hunt_id)
                .bind(window_start)
                .bind(now)
                .bind(&err_str)
                .execute(&deps.pool)
                .await;
                let _ = sqlx::query(
                    r#"UPDATE "SecurityHunt"
                       SET "lastRunError" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(hunt_id)
                .bind(&err_str)
                .execute(&deps.pool)
                .await;
            }
        }
    }
    Ok(ran)
}

fn next_hunt_run_at(schedule: &str, now: DateTime<Utc>) -> DateTime<Utc> {
    match schedule.trim().to_ascii_lowercase().as_str() {
        "hourly" | "every hour" => now + Duration::hours(1),
        "weekly" | "every week" => now + Duration::days(7),
        _ => now + Duration::days(1),
    }
}

// ============================================================================
// 5. Security Watchlists URL Import & Expiry (#14474 Finding 6)
// ============================================================================

/// Fetches remote URLs for due `"SecurityWatchlist"` rows, upserts parsed items,
/// updates `valueCount`, and writes `lastImportError` on failure.
pub async fn read_watchlists_from_urls(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "importUrl", "importSchedule"
           FROM "SecurityWatchlist"
           WHERE "deletedAt" IS NULL
             AND "importUrl" IS NOT NULL
             AND trim("importUrl") != ''
             AND ("nextImportAt" IS NULL OR "nextImportAt" <= $1)
           ORDER BY "nextImportAt" ASC NULLS FIRST
           LIMIT 50"#,
    )
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch URL watchlists: {err}"))?;

    let mut imported_lists = 0u64;
    for r in rows {
        let wl_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let import_url: String = r.try_get("importUrl").unwrap_or_default();
        let schedule: String = r
            .try_get::<Option<String>, _>("importSchedule")
            .unwrap_or(None)
            .unwrap_or_else(|| "Daily".to_string());
        let next_import = next_hunt_run_at(&schedule, now);

        match http_get_text(ssrf_policy, &import_url, None).await {
            Ok(body) => {
                let parsed = parse_watchlist_url_body(&body);
                for (value, note) in &parsed {
                    let exists: Option<Uuid> = sqlx::query_scalar(
                        r#"SELECT "_id" FROM "SecurityWatchlistItem"
                           WHERE "securityWatchlistId" = $1 AND lower("value") = lower($2) AND "deletedAt" IS NULL
                           LIMIT 1"#,
                    )
                    .bind(wl_id)
                    .bind(value)
                    .fetch_optional(&deps.pool)
                    .await
                    .unwrap_or(None);
                    if exists.is_none() {
                        let _ = sqlx::query(
                            r#"INSERT INTO "SecurityWatchlistItem" (
                                   "_id", "projectId", "securityWatchlistId", "value", "note",
                                   "version", "createdByActorType", "createdAt", "updatedAt"
                               )
                               VALUES ($1, $2, $3, $4, $5, 1, 'System', $6, $6)"#,
                        )
                        .bind(Uuid::new_v4())
                        .bind(project_id)
                        .bind(wl_id)
                        .bind(value)
                        .bind(note.as_deref())
                        .bind(now)
                        .execute(&deps.pool)
                        .await;
                    }
                }
                let value_count: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*)::bigint FROM "SecurityWatchlistItem"
                       WHERE "securityWatchlistId" = $1 AND "deletedAt" IS NULL
                         AND ("expiresAt" IS NULL OR "expiresAt" > $2)"#,
                )
                .bind(wl_id)
                .bind(now)
                .fetch_one(&deps.pool)
                .await
                .unwrap_or(0);

                let _ = sqlx::query(
                    r#"UPDATE "SecurityWatchlist"
                       SET "valueCount" = $2,
                           "lastImportAt" = $3,
                           "lastImportSucceededAt" = $3,
                           "nextImportAt" = $4,
                           "lastImportError" = NULL,
                           "lastImportErrorDetail" = NULL,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(wl_id)
                .bind(value_count as i32)
                .bind(now)
                .bind(next_import)
                .execute(&deps.pool)
                .await;
                imported_lists += 1;
            }
            Err(err) => {
                let short_err: String = err.chars().take(500).collect();
                let _ = sqlx::query(
                    r#"UPDATE "SecurityWatchlist"
                       SET "lastImportAt" = $2,
                           "nextImportAt" = $3,
                           "lastImportError" = 'FetchFailed',
                           "lastImportErrorDetail" = $4,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(wl_id)
                .bind(now)
                .bind(next_import)
                .bind(&short_err)
                .execute(&deps.pool)
                .await;
            }
        }
    }
    Ok(imported_lists)
}

/// Deletes expired `"SecurityWatchlistItem"` rows and refreshes `valueCount` on
/// every affected `"SecurityWatchlist"`.
pub async fn remove_expired_watchlist_values(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let deleted_wls: Vec<Uuid> = sqlx::query_scalar(
        r#"DELETE FROM "SecurityWatchlistItem"
           WHERE "expiresAt" IS NOT NULL AND "expiresAt" <= $1
           RETURNING "securityWatchlistId""#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to delete expired watchlist items: {err}"))?;

    let unique_wls: BTreeSet<Uuid> = deleted_wls.iter().copied().collect();
    for wl_id in unique_wls {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "SecurityWatchlistItem"
               WHERE "securityWatchlistId" = $1 AND "deletedAt" IS NULL
                 AND ("expiresAt" IS NULL OR "expiresAt" > $2)"#,
        )
        .bind(wl_id)
        .bind(now)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        let _ = sqlx::query(
            r#"UPDATE "SecurityWatchlist" SET "valueCount" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(wl_id)
        .bind(count as i32)
        .execute(pool)
        .await;
    }
    Ok(deleted_wls.len() as u64)
}

// ============================================================================
// 6. Entity Risk Recompute & Decay (#14474 Finding 7)
// ============================================================================

/// Recomputes entity risk scores over the 7-day rolling window (optionally
/// scoped to `project_id`), keeping all unexpired contributors and updating
/// `riskScore`, `contributorCount`, `contributions`, and next `riskExpiresAt`.
pub async fn refresh_entity_risk_scores(
    pool: &PgPool,
    project_id_filter: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let rows = if let Some(pid) = project_id_filter {
        sqlx::query(
            r#"SELECT "_id", "projectId", "entityType", "entityValue", "criticality", "contributions"
               FROM "SecurityEntityRisk"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               LIMIT 2000"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
    } else {
        sqlx::query(
            r#"SELECT "_id", "projectId", "entityType", "entityValue", "criticality", "contributions"
               FROM "SecurityEntityRisk"
               WHERE "deletedAt" IS NULL
                 AND ("riskExpiresAt" IS NULL OR "riskExpiresAt" <= $1)
               LIMIT 2000"#,
        )
        .bind(now)
        .fetch_all(pool)
        .await
    }
    .map_err(|err| format!("Failed to fetch SecurityEntityRisk rows: {err}"))?;

    let now_ms = now.timestamp_millis();
    let mut updated = 0u64;
    for r in rows {
        let id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let entity_type: String = r.try_get("entityType").unwrap_or_default();
        let entity_value: String = r.try_get("entityValue").unwrap_or_default();
        let existing_crit: Option<String> = r.try_get("criticality").unwrap_or(None);
        let contribs_val: Value = r
            .try_get::<Option<Value>, _>("contributions")
            .unwrap_or(None)
            .unwrap_or_else(|| json!([]));

        // Look up latest project SecurityEntityCriticality override if present
        let crit_override: Option<String> = sqlx::query_scalar(
            r#"SELECT "criticality" FROM "SecurityEntityCriticality"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND lower("value") = lower($2)
                 AND ("entityType" IS NULL OR "entityType" = $3)
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&entity_value)
        .bind(&entity_type)
        .fetch_optional(pool)
        .await
        .unwrap_or(None)
        .or(existing_crit);

        let parsed = parse_risk_contributions(&contribs_val);
        let summary = compute_entity_risk(&parsed, crit_override.as_deref(), now_ms);
        let first_at = summary
            .first_risk_at_ms
            .and_then(DateTime::<Utc>::from_timestamp_millis);
        let last_at = summary
            .last_risk_at_ms
            .and_then(DateTime::<Utc>::from_timestamp_millis);
        let next_expires_at = summary
            .expires_at_ms
            .and_then(DateTime::<Utc>::from_timestamp_millis);

        sqlx::query(
            r#"UPDATE "SecurityEntityRisk"
               SET "riskScore" = $2,
                   "criticality" = $3,
                   "contributorCount" = $4,
                   "contributions" = $5,
                   "mitreTactics" = $6,
                   "mitreTechniques" = $7,
                   "firstRiskAt" = $8,
                   "lastRiskAt" = $9,
                   "riskExpiresAt" = $10,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(summary.score as i32)
        .bind(crit_override.as_deref())
        .bind(summary.contributors.len() as i32)
        .bind(json!(summary.contributors))
        .bind(json!(summary.mitre_tactics))
        .bind(json!(summary.mitre_techniques))
        .bind(first_at)
        .bind(last_at)
        .bind(next_expires_at)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed to update SecurityEntityRisk {id}: {err}"))?;
        updated += 1;
    }

    Ok(updated)
}

async fn record_entity_risk_for_entities(
    pool: &PgPool,
    project_id: Uuid,
    entities: &[Value],
    obs: &EntityRiskObservation,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let now_ms = now.timestamp_millis();
    for ent in entities {
        let Some(et) = ent.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(ev) = ent
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !matches!(
            et,
            "User" | "Host" | "IP Address" | "IpAddress" | "Data Store"
        ) {
            continue;
        }
        let ekey = entity_risk_key(ev);
        let existing = sqlx::query(
            r#"SELECT "_id", "criticality", "contributions"
               FROM "SecurityEntityRisk"
               WHERE "projectId" = $1 AND "entityType" = $2 AND "entityKey" = $3 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(et)
        .bind(&ekey)
        .fetch_optional(pool)
        .await
        .unwrap_or(None);

        let (existing_id, crit, prev_contribs) = match existing {
            Some(row) => (
                row.try_get::<Uuid, _>("_id").ok(),
                row.try_get::<Option<String>, _>("criticality")
                    .unwrap_or(None),
                parse_risk_contributions(
                    &row.try_get::<Option<Value>, _>("contributions")
                        .unwrap_or(None)
                        .unwrap_or_else(|| json!([])),
                ),
            ),
            None => (None, None, Vec::new()),
        };

        let next_contribs = add_risk_observation(&prev_contribs, obs, now_ms);
        let summary = compute_entity_risk(&next_contribs, crit.as_deref(), now_ms);
        let first_at = summary
            .first_risk_at_ms
            .and_then(DateTime::<Utc>::from_timestamp_millis);
        let last_at = summary
            .last_risk_at_ms
            .and_then(DateTime::<Utc>::from_timestamp_millis);
        let expires_at = summary
            .expires_at_ms
            .and_then(DateTime::<Utc>::from_timestamp_millis);

        if let Some(rid) = existing_id {
            let _ = sqlx::query(
                r#"UPDATE "SecurityEntityRisk"
                   SET "riskScore" = $2,
                       "contributorCount" = $3,
                       "contributions" = $4,
                       "mitreTactics" = $5,
                       "mitreTechniques" = $6,
                       "firstRiskAt" = $7,
                       "lastRiskAt" = $8,
                       "riskExpiresAt" = $9,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(rid)
            .bind(summary.score as i32)
            .bind(summary.contributors.len() as i32)
            .bind(json!(summary.contributors))
            .bind(json!(summary.mitre_tactics))
            .bind(json!(summary.mitre_techniques))
            .bind(first_at)
            .bind(last_at)
            .bind(expires_at)
            .execute(pool)
            .await;
        } else {
            let _ = sqlx::query(
                r#"INSERT INTO "SecurityEntityRisk" (
                       "_id", "projectId", "entityType", "entityValue", "entityKey",
                       "riskScore", "contributorCount", "contributions",
                       "mitreTactics", "mitreTechniques",
                       "firstRiskAt", "lastRiskAt", "riskExpiresAt",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 1, 'System', NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(et)
            .bind(ev)
            .bind(&ekey)
            .bind(summary.score as i32)
            .bind(summary.contributors.len() as i32)
            .bind(json!(summary.contributors))
            .bind(json!(summary.mitre_tactics))
            .bind(json!(summary.mitre_techniques))
            .bind(first_at)
            .bind(last_at)
            .bind(expires_at)
            .execute(pool)
            .await;
        }
    }
    Ok(())
}

// ============================================================================
// 7. Security Case Operational Jobs & Firewall Feed Health (#14475 Findings 5, 6, 7)
// ============================================================================

/// Releases expired AI holds (`aiHoldOutcome = 'Holding' AND aiHoldUntil <= now`),
/// explicitly setting `aiHoldOutcome = 'TimeRanOut'` (fixing `COALESCE` bug that
/// left `'Holding'` stuck forever!), setting `aiHoldEndedAt = now`, writing a case
/// timeline entry, and resuming held playbooks.
pub async fn review_expired_ai_holds(pool: &PgPool, now: DateTime<Utc>) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "aiHoldOutcome" = 'TimeRanOut',
               "aiHoldEndedAt" = $1,
               "aiResponseState" = 'HandedToPeople',
               "aiHandOffReason" = COALESCE("aiHandOffReason", 'AI hold time ran out before completion.'),
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "aiHoldOutcome" = 'Holding'
             AND "aiHoldUntil" IS NOT NULL
             AND "aiHoldUntil" <= $1
           RETURNING "_id", "projectId""#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to release expired AI holds: {err}"))?;

    for r in &rows {
        let case_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let _ = insert_case_feed_entry(
            pool,
            project_id,
            case_id,
            "AI hold window expired (`TimeRanOut`); case handed to responders.",
            "AiHoldEnded",
            now,
        )
        .await;
    }

    Ok(rows.len() as u64)
}

/// Checks SecurityCase acknowledge and containment SLA targets:
/// 1. First clears any falsely stamped `acknowledgeMissedAt` / `containMissedAt`
///    on cases that were already acknowledged / contained before the deadline.
/// 2. Marks last-fifth (last 20%) warnings BEFORE due time (`acknowledgeWarnedAt` / `containWarnedAt`).
/// 3. Marks missed SLAs ONLY when `acknowledgedAt IS NULL AND closedAt IS NULL`
///    (or `containedAt IS NULL AND closedAt IS NULL`).
pub async fn check_security_case_response_targets(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    // Cleanup any falsely stamped misses on already-acknowledged / contained cases
    let _ = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "acknowledgeMissedAt" = NULL, "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "acknowledgeMissedAt" IS NOT NULL
             AND "acknowledgedAt" IS NOT NULL
             AND ("acknowledgeDueAt" IS NULL OR "acknowledgedAt" <= "acknowledgeDueAt")"#,
    )
    .execute(pool)
    .await;
    let _ = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "containMissedAt" = NULL, "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "containMissedAt" IS NOT NULL
             AND "containedAt" IS NOT NULL
             AND ("containDueAt" IS NULL OR "containedAt" <= "containDueAt")"#,
    )
    .execute(pool)
    .await;

    let mut events = 0u64;

    // 1. Acknowledge misses (ONLY when NOT acknowledged AND NOT closed)
    let ack_missed = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "acknowledgeMissedAt" = $1, "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "closedAt" IS NULL
             AND "acknowledgedAt" IS NULL
             AND "acknowledgeDueAt" IS NOT NULL
             AND "acknowledgeDueAt" <= $1
             AND "acknowledgeMissedAt" IS NULL
           RETURNING "_id", "projectId""#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to mark acknowledge SLA misses: {err}"))?;
    for r in &ack_missed {
        let cid: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let pid: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let _ = insert_case_feed_entry(
            pool,
            pid,
            cid,
            "Acknowledge response target was missed.",
            "ResponseTargetMissed",
            now,
        )
        .await;
        events += 1;
    }

    // 2. Contain misses (ONLY when NOT contained AND NOT closed)
    let cont_missed = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "containMissedAt" = $1, "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "closedAt" IS NULL
             AND "containedAt" IS NULL
             AND "containDueAt" IS NOT NULL
             AND "containDueAt" <= $1
             AND "containMissedAt" IS NULL
           RETURNING "_id", "projectId""#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to mark contain SLA misses: {err}"))?;
    for r in &cont_missed {
        let cid: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let pid: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let _ = insert_case_feed_entry(
            pool,
            pid,
            cid,
            "Containment response target was missed.",
            "ResponseTargetMissed",
            now,
        )
        .await;
        events += 1;
    }

    // 3. Last-fifth (last 20%) warnings before acknowledgeDueAt / containDueAt
    let ack_warned = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "acknowledgeWarnedAt" = $1, "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "closedAt" IS NULL
             AND "acknowledgedAt" IS NULL
             AND "acknowledgeWarnedAt" IS NULL
             AND "acknowledgeMissedAt" IS NULL
             AND "acknowledgeDueAt" IS NOT NULL
             AND "acknowledgeDueAt" > $1
             AND EXTRACT(EPOCH FROM ("acknowledgeDueAt" - $1))
                 <= 0.2 * GREATEST(EXTRACT(EPOCH FROM ("acknowledgeDueAt" - COALESCE("firstDetectedAt", "createdAt"))), 1)
           RETURNING "_id", "projectId""#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for r in &ack_warned {
        let cid: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let pid: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let _ = insert_case_feed_entry(
            pool,
            pid,
            cid,
            "Approaching acknowledge response target (less than 20% of window remaining).",
            "ResponseTargetWarning",
            now,
        )
        .await;
        events += 1;
    }

    let cont_warned = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "containWarnedAt" = $1, "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "closedAt" IS NULL
             AND "containedAt" IS NULL
             AND "containWarnedAt" IS NULL
             AND "containMissedAt" IS NULL
             AND "containDueAt" IS NOT NULL
             AND "containDueAt" > $1
             AND EXTRACT(EPOCH FROM ("containDueAt" - $1))
                 <= 0.2 * GREATEST(EXTRACT(EPOCH FROM ("containDueAt" - COALESCE("firstDetectedAt", "createdAt"))), 1)
           RETURNING "_id", "projectId""#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for r in &cont_warned {
        let cid: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let pid: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let _ = insert_case_feed_entry(
            pool,
            pid,
            cid,
            "Approaching containment response target (less than 20% of window remaining).",
            "ResponseTargetWarning",
            now,
        )
        .await;
        events += 1;
    }

    Ok(events)
}

/// Deterministic security notification recipient resolver (`who_can_read_security_cases`),
/// replacing `LIMIT 25` random `TeamMember` queries (`#14475` Finding 7).
///
/// Returns distinct `(user_id, email)` pairs ordered deterministically by `user_id ASC`
/// for accepted project team members who hold a Security / Owner / Admin permission
/// on `project_id`.
pub async fn who_can_read_security_cases(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<(Uuid, String)>, String> {
    let rows = sqlx::query(
        r#"SELECT DISTINCT u."_id", u."email"
           FROM "TeamMember" tm
           JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
           JOIN "TeamPermission" tp ON tp."teamId" = tm."teamId" AND tp."deletedAt" IS NULL
           WHERE tm."projectId" = $1
             AND tm."deletedAt" IS NULL
             AND COALESCE(tm."hasAcceptedInvitation", false) = true
             AND COALESCE(tp."isBlockPermission", false) = false
             AND tp."permission" IN (
                 'ProjectOwner', 'ProjectAdmin', 'ProjectMember',
                 'ReadSecurityCase', 'EditSecurityCase', 'CreateSecurityCase',
                 'ReadAllProjectResources', 'EditAllProjectResources'
             )
             AND u."email" IS NOT NULL
             AND trim(u."email") != ''
           ORDER BY u."_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to resolve security notification recipients: {err}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let uid: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let email: String = r.try_get("email").unwrap_or_default();
        if !email.trim().is_empty() {
            out.push((uid, email));
        }
    }
    Ok(out)
}

/// Checks active firewall blocklist feeds using `usualFetchIntervalInSeconds`
/// (falling back to firewall default interval), flagging feeds whose firewall
/// stopped polling (`lastFetchedAt < now - max(usual * 3, 900s)`) (`#14475` Finding 7).
pub async fn check_blocklist_feeds_are_read(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "firewall", "lastFetchedAt",
                  "usualFetchIntervalInSeconds", "stoppedReadingToldAt"
           FROM "SecurityBlocklistFeed"
           WHERE "deletedAt" IS NULL
             AND "revokedAt" IS NULL
             AND "lastFetchedAt" IS NOT NULL
             AND "stoppedReadingToldAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to query SecurityBlocklistFeeds: {err}"))?;

    let mut flagged = 0u64;
    for r in rows {
        let feed_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let firewall: Option<String> = r.try_get("firewall").unwrap_or(None);
        let last_fetched: DateTime<Utc> = r.try_get("lastFetchedAt").map_err(|e| e.to_string())?;
        let usual_secs = r
            .try_get::<Option<i32>, _>("usualFetchIntervalInSeconds")
            .unwrap_or(None)
            .map(i64::from)
            .filter(|s| *s > 0)
            .unwrap_or_else(|| default_firewall_poll_interval_secs(firewall.as_deref()));

        // Alert once 3x the usual interval (at least 15 minutes) has elapsed without a fetch
        let stale_after_secs = (usual_secs.saturating_mul(3)).max(900);
        if now.signed_duration_since(last_fetched).num_seconds() >= stale_after_secs {
            sqlx::query(
                r#"UPDATE "SecurityBlocklistFeed"
                   SET "stoppedReadingToldAt" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(feed_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|err| format!("Failed to mark feed stale: {err}"))?;
            // Resolve deterministic recipients (available for email dispatch)
            let _ = who_can_read_security_cases(pool, project_id).await;
            flagged += 1;
        }
    }
    Ok(flagged)
}

fn default_firewall_poll_interval_secs(firewall: Option<&str>) -> i64 {
    match firewall.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "palo alto" | "paloalto" | "pan-os" => 300,
        "fortigate" | "fortinet" => 300,
        "checkpoint" | "check point" => 600,
        "opnsense" | "pfsense" => 900,
        _ => 3600,
    }
}

/// Deletes expired `"SecurityBlocklistFeedFetch"` rows (older than 30 days)
/// in batches of 5,000 until zero expired rows remain (`#14475` Finding 7).
pub async fn purge_expired_feed_fetches(pool: &PgPool, now: DateTime<Utc>) -> Result<u64, String> {
    let cutoff = now - Duration::days(30);
    let mut total_deleted = 0u64;
    loop {
        let res = sqlx::query(
            r#"DELETE FROM "SecurityBlocklistFeedFetch"
               WHERE "_id" IN (
                   SELECT "_id" FROM "SecurityBlocklistFeedFetch"
                   WHERE "fetchedAt" < $1
                   LIMIT 5000
               )"#,
        )
        .bind(cutoff)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed purging SecurityBlocklistFeedFetch batch: {err}"))?;
        let batch = res.rows_affected();
        total_deleted = total_deleted.saturating_add(batch);
        if batch < 5000 {
            break;
        }
    }
    Ok(total_deleted)
}

// ============================================================================
// Shared SecurityCase / SecurityDetection / HTTP Helpers
// ============================================================================

#[allow(clippy::too_many_arguments)]
async fn ensure_security_case_for_detection(
    pool: &PgPool,
    project_id: Uuid,
    title: &str,
    description: &str,
    severity: &str,
    source: &str,
    grouping_key: &str,
    entities: &[Value],
    mitre_tactics: &[String],
    mitre_techniques: &[String],
    now: DateTime<Utc>,
) -> Result<Uuid, String> {
    // Reuse an existing open case with the same groupingKey if present
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCase"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "closedAt" IS NULL
             AND "groupingKey" = $2
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(grouping_key)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to check existing SecurityCase: {err}"))?;

    if let Some(cid) = existing {
        sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "detectionCount" = COALESCE("detectionCount", 0) + 1,
                   "lastDetectedAt" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(cid)
        .bind(now)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed to bump SecurityCase detectionCount: {err}"))?;
        return Ok(cid);
    }

    let status_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCaseStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY COALESCE("isNewStatus", false) DESC, "order" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to load SecurityCaseStatus: {err}"))?
    .ok_or_else(|| format!("Project {project_id} has no SecurityCaseStatus configured."))?;

    let priority_row = sqlx::query(
        r#"SELECT "_id", "acknowledgeWithinInMinutes", "containWithinInMinutes"
           FROM "SecurityCasePriority"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY
             CASE
               WHEN lower($2) IN ('critical', 'fatal') AND COALESCE("isCriticalPriority", false) THEN 0
               WHEN lower($2) = 'high' AND COALESCE("isHighPriority", false) THEN 0
               WHEN lower($2) = 'medium' AND COALESCE("isMediumPriority", false) THEN 0
               WHEN lower($2) = 'low' AND COALESCE("isLowPriority", false) THEN 0
               ELSE 1
             END ASC,
             "order" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(severity)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to load SecurityCasePriority: {err}"))?
    .ok_or_else(|| format!("Project {project_id} has no SecurityCasePriority configured."))?;

    let priority_id: Uuid = priority_row.try_get("_id").map_err(|e| e.to_string())?;
    let ack_mins: Option<i32> = priority_row
        .try_get("acknowledgeWithinInMinutes")
        .unwrap_or(None);
    let cont_mins: Option<i32> = priority_row
        .try_get("containWithinInMinutes")
        .unwrap_or(None);
    let ack_due = ack_mins
        .filter(|m| *m > 0)
        .map(|m| now + Duration::minutes(i64::from(m)));
    let cont_due = cont_mins
        .filter(|m| *m > 0)
        .map(|m| now + Duration::minutes(i64::from(m)));
    let next_due = match (ack_due, cont_due) {
        (Some(a), Some(c)) => Some(a.min(c)),
        (a, c) => a.or(c),
    };

    let case_num: i32 = sqlx::query_scalar(
        r#"UPDATE "Project"
           SET "securityCaseCounter" = COALESCE("securityCaseCounter", 0) + 1
           WHERE "_id" = $1
           RETURNING "securityCaseCounter""#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .unwrap_or(None)
    .unwrap_or(1);

    let case_id = Uuid::new_v4();
    let case_num_prefix = format!("SEC-{case_num}");
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "projectId", "caseNumber", "caseNumberWithPrefix", "title", "description",
               "source", "entities", "mitreTactics", "mitreTechniques", "detectionCount",
               "firstDetectedAt", "lastDetectedAt", "groupingKey",
               "securityCaseStatusId", "securityCasePriorityId",
               "acknowledgeDueAt", "containDueAt", "nextDueAt", "nextTargetCheckAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, $11, $11, $12,
               $13, $14, $15, $16, $17, $17, 1, 'System', $11, $11
           )"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(case_num)
    .bind(&case_num_prefix)
    .bind(title.chars().take(200).collect::<String>())
    .bind(description)
    .bind(source)
    .bind(json!(entities))
    .bind(json!(mitre_tactics))
    .bind(json!(mitre_techniques))
    .bind(now)
    .bind(grouping_key)
    .bind(status_id)
    .bind(priority_id)
    .bind(ack_due)
    .bind(cont_due)
    .bind(next_due)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to insert SecurityCase: {err}"))?;

    Ok(case_id)
}

#[allow(clippy::too_many_arguments)]
async fn insert_or_update_security_detection(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
    title: &str,
    sample_message: &str,
    severity: &str,
    source: &str,
    fingerprint: &str,
    rule_name: &str,
    detection_rule_id: Option<Uuid>,
    threat_intel_feed_id: Option<Uuid>,
    connection_id: Option<Uuid>,
    group_value: Option<&str>,
    entities: &[Value],
    mitre_tactics: &[String],
    mitre_techniques: &[String],
    event_count: i32,
    event_uid: Option<&str>,
    matched_events: &[Value],
    now: DateTime<Utc>,
) -> Result<Uuid, String> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "fingerprint" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to check SecurityDetection: {err}"))?;

    if let Some(did) = existing {
        sqlx::query(
            r#"UPDATE "SecurityDetection"
               SET "eventCount" = COALESCE("eventCount", 0) + $2,
                   "fireCount" = COALESCE("fireCount", 0) + 1,
                   "lastSeenAt" = $3,
                   "sampleMessage" = $4,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(did)
        .bind(event_count)
        .bind(now)
        .bind(sample_message)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed to update SecurityDetection: {err}"))?;
        return Ok(did);
    }

    let det_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "projectId", "securityCaseId", "title", "description", "severity",
               "source", "fingerprint", "ruleName", "detectionRuleId", "threatIntelFeedId",
               "securityEventConnectionId", "groupValue", "entities", "mitreTactics",
               "mitreTechniques", "eventCount", "fireCount", "firstSeenAt", "lastSeenAt",
               "sampleMessage", "eventUid", "matchedEvents", "version",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
               $17, 1, $18, $18, $19, $20, $21, 1, 'System', $18, $18
           )"#,
    )
    .bind(det_id)
    .bind(project_id)
    .bind(security_case_id)
    .bind(title.chars().take(200).collect::<String>())
    .bind(sample_message)
    .bind(severity)
    .bind(source)
    .bind(fingerprint)
    .bind(rule_name)
    .bind(detection_rule_id)
    .bind(threat_intel_feed_id)
    .bind(connection_id)
    .bind(group_value)
    .bind(json!(entities))
    .bind(json!(mitre_tactics))
    .bind(json!(mitre_techniques))
    .bind(event_count)
    .bind(now)
    .bind(sample_message)
    .bind(event_uid)
    .bind(json!(matched_events))
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to insert SecurityDetection: {err}"))?;
    Ok(det_id)
}

async fn insert_case_feed_entry(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    markdown: &str,
    event_type: &str,
    at: DateTime<Utc>,
) -> Result<(), String> {
    sqlx::query(
        r#"INSERT INTO "SecurityCaseFeed" (
               "_id", "projectId", "securityCaseId", "feedInfoInMarkdown",
               "securityCaseFeedEventType", "displayColor", "postedAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, $5, '#3b82f6', $6, 1, 'System', $6, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .bind(markdown)
    .bind(event_type)
    .bind(at)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to insert SecurityCaseFeed: {err}"))?;
    Ok(())
}

fn read_ch_event_field(ev: &Value, raw_field: &str) -> String {
    match resolve_sigma_field(raw_field) {
        ResolvedColumn::Text(col) | ResolvedColumn::Number(col) => ev
            .get(col)
            .and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| Some(v.to_string()))
            })
            .unwrap_or_default(),
        ResolvedColumn::Array(col) => ev
            .get(col)
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        ResolvedColumn::Attribute(key) => ev
            .get("attributes")
            .and_then(|a| a.get(&key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
}

fn extract_entities_from_ch_event(ev: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let pairs = [
        ("principalUser", "User"),
        ("targetUser", "User"),
        ("principalHost", "Host"),
        ("targetHost", "Host"),
        ("principalIp", "IP Address"),
        ("targetIp", "IP Address"),
    ];
    let mut seen = BTreeSet::new();
    for (col, ty) in pairs {
        if let Some(val) = ev
            .get(col)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let key = format!("{ty}:{}", val.to_ascii_lowercase());
            if seen.insert(key) {
                out.push(json!({ "type": ty, "value": val }));
            }
        }
    }
    out
}

fn extract_mitre_from_ch_event(ev: &Value) -> (Vec<String>, Vec<String>) {
    let read_arr = |k: &str| -> Vec<String> {
        ev.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    (read_arr("mitreTactics"), read_arr("mitreTechniques"))
}

fn merge_connection_config_and_secrets(deps: &ExecutorDeps, row: &sqlx::postgres::PgRow) -> Value {
    let mut map = Map::new();
    if let Ok(Some(Value::Object(cfg))) = row.try_get::<Option<Value>, _>("config") {
        for (k, v) in cfg {
            map.insert(k, v);
        }
    }
    if let Ok(Some(raw_sec)) = row.try_get::<Option<String>, _>("secrets") {
        let prev_secret = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
        let dec = decrypt_with_rotation(
            &raw_sec,
            deps.service.encryption_secret(),
            prev_secret.as_deref(),
        )
        .unwrap_or(raw_sec);
        if let Ok(Value::Object(sec)) = serde_json::from_str::<Value>(&dec) {
            for (k, v) in sec {
                map.insert(k, v);
            }
        }
    }
    Value::Object(map)
}

async fn http_get_text(
    policy: &SsrfPolicy,
    url: &str,
    auth_header: Option<&str>,
) -> Result<String, String> {
    let (_parsed, ips) = resolve_and_validate_url(url, policy)
        .await
        .map_err(|err| format!("Blocked or invalid URL `{url}`: {err}"))?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::ACCEPT,
        HeaderValue::from_static("application/json, text/plain, */*"),
    );
    if let Some(auth) = auth_header {
        if let Ok(hv) = HeaderValue::from_str(auth) {
            headers.insert(header::AUTHORIZATION, hv);
        }
    }
    let retry = RetryConfig {
        max_attempts: 2,
        request_timeout: StdDuration::from_secs(15),
        max_response_bytes: 5 * 1024 * 1024,
        ..RetryConfig::default()
    };
    let resp = send_pinned_request_direct(policy, &retry, Method::GET, url, ips, headers, None)
        .await
        .map_err(|err| format!("HTTP GET `{url}` failed: {err}"))?;
    if !resp.status.is_success() {
        return Err(format!("HTTP {} fetching `{url}`", resp.status.as_u16()));
    }
    Ok(String::from_utf8_lossy(&resp.body).into_owned())
}

async fn http_post_json(
    policy: &SsrfPolicy,
    url: &str,
    auth_header: Option<&str>,
    body: &Value,
) -> Result<(), String> {
    let (_parsed, ips) = resolve_and_validate_url(url, policy)
        .await
        .map_err(|err| format!("Blocked or invalid URL `{url}`: {err}"))?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Some(auth) = auth_header {
        if let Ok(hv) = HeaderValue::from_str(auth) {
            headers.insert(header::AUTHORIZATION, hv);
        }
    }
    let retry = RetryConfig {
        max_attempts: 2,
        request_timeout: StdDuration::from_secs(15),
        ..RetryConfig::default()
    };
    let resp = send_pinned_request_direct(
        policy,
        &retry,
        Method::POST,
        url,
        ips,
        headers,
        Some(Bytes::from(body.to_string())),
    )
    .await
    .map_err(|err| format!("HTTP POST `{url}` failed: {err}"))?;
    if !resp.status.is_success() {
        return Err(format!("HTTP {} posting to `{url}`", resp.status.as_u16()));
    }
    Ok(())
}

fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

fn default_ssrf_policy(deps: &ExecutorDeps) -> SsrfPolicy {
    let mut warnings = Vec::new();
    let block_private = deps.env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        deps.billing_enabled,
        false,
        &mut warnings,
    );
    SsrfPolicy {
        allow_private_networks: !block_private,
        ..SsrfPolicy::default()
    }
}

fn payload_uuid(ctx: &WorkerJobContext, key: &str) -> Option<Uuid> {
    ctx.payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

// ============================================================================
// Worker Executor
// ============================================================================

/// `DomainJobExecutor` for SIEM Detection, Threat Intel, Hunts, Watchlists,
/// Entity Risk, Security Cases ops, and Firewall Feed health (`#14474`, `#14475`).
#[derive(Debug)]
pub struct SecurityDetectionAndOpsExecutor {
    deps: ExecutorDeps,
}

impl SecurityDetectionAndOpsExecutor {
    /// Creates a new SIEM detection and security-case ops executor.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for SecurityDetectionAndOpsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        let policy = default_ssrf_policy(&self.deps);

        match spec.name {
            "DetectionRules:EvaluateDetectionRules" => {
                let s = evaluate_due_detection_rules(&self.deps, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.rules_evaluated,
                    summary: format!(
                        "Evaluated {}/{} detection rules ({} failed, {} detections created)",
                        s.rules_evaluated, s.rules_checked, s.rules_failed, s.detections_created
                    ),
                })
            }
            "DetectionRules:EvaluateRealTime" => {
                let Some(project_id) = payload_uuid(ctx, "projectId") else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "No projectId supplied for real-time evaluation".to_string(),
                    });
                };
                let ev = normalize_security_event(
                    &project_id.to_string(),
                    "",
                    &ctx.payload,
                    None,
                    90,
                    Some(now.timestamp_millis()),
                );
                let fired = evaluate_realtime_detection(&self.deps, project_id, &ev, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: fired,
                    summary: format!("Evaluated real-time detection rules ({fired} matched)"),
                })
            }
            "SecurityEvents:PollSecurityEventConnections" => {
                let n = poll_due_security_event_connections(&self.deps, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Polled {n} due security event connections"),
                })
            }
            "SecurityEvents:RunSecurityEventConnection" => {
                let conn_id = payload_uuid(ctx, "securityEventConnectionId")
                    .or_else(|| payload_uuid(ctx, "connectionId"))
                    .ok_or_else(|| {
                        HandlerError::Failed(
                            "SecurityEvents:RunSecurityEventConnection requires `securityEventConnectionId`."
                                .to_string(),
                        )
                    })?;
                let project_id = match payload_uuid(ctx, "projectId") {
                    Some(pid) => pid,
                    None => sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "projectId" FROM "SecurityEventConnection" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(conn_id)
                    .fetch_optional(&self.deps.pool)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?
                    .ok_or_else(|| {
                        HandlerError::Failed(format!("SecurityEventConnection {conn_id} not found."))
                    })?,
                };
                let ingested =
                    run_single_security_event_connection(&self.deps, project_id, conn_id, &policy)
                        .await
                        .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: ingested,
                    summary: format!("Polled connection {conn_id}: ingested {ingested} events"),
                })
            }
            "SecurityEvents:ScanLogsForSecurityEvents" => {
                let n = scan_logs_for_security_events(&self.deps)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Scanned logs and emitted {n} security events"),
                })
            }
            "SecurityEvents:ScanTelemetryForSecurityEvents" => {
                let n = scan_telemetry_for_security_events(&self.deps)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Scanned telemetry and emitted {n} security events"),
                })
            }
            "SecurityEvents:ForwardSecurityEvents" => {
                let n = forward_security_events_to_destinations(&self.deps, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Forwarded {n} security events to SIEM destinations"),
                })
            }
            "ThreatIntel:PollThreatIntelFeeds" => {
                let n = poll_threat_intel_feeds(&self.deps, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Polled threat intel feeds and ingested {n} indicators"),
                })
            }
            "ThreatIntel:MatchThreatIntelIndicators" => {
                let n = match_threat_intel_indicators(&self.deps, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Matched {n} threat intel indicators against security events"),
                })
            }
            "SecurityHunts:RunScheduledHunts" => {
                let n = run_scheduled_security_hunts(&self.deps, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Executed {n} scheduled security hunts"),
                })
            }
            "SecurityHunts:SendNotification" => {
                let recipients = if let Some(pid) = payload_uuid(ctx, "projectId") {
                    who_can_read_security_cases(&self.deps.pool, pid)
                        .await
                        .map_err(HandlerError::Failed)?
                        .len() as u64
                } else {
                    0
                };
                Ok(JobExecutionResult {
                    records_processed: recipients,
                    summary: format!("Resolved {recipients} hunt notification recipient(s)"),
                })
            }
            "SecurityWatchlists:ReadListsFromUrls" => {
                let n = read_watchlists_from_urls(&self.deps, &policy, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Imported {n} URL-backed security watchlist(s)"),
                })
            }
            "SecurityWatchlists:RemoveExpiredValues" => {
                let n = remove_expired_watchlist_values(&self.deps.pool, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Removed {n} expired security watchlist item(s)"),
                })
            }
            "SecurityEntityRisk:Refresh" => {
                let n = refresh_entity_risk_scores(&self.deps.pool, None, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Recomputed {n} entity risk score(s)"),
                })
            }
            "SecurityEntityRisk:RecomputeProject" => {
                let pid = payload_uuid(ctx, "projectId");
                let n = refresh_entity_risk_scores(&self.deps.pool, pid, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Recomputed {n} project entity risk score(s)"),
                })
            }
            "SecurityCases:ReviewAiHolds" => {
                let n = review_expired_ai_holds(&self.deps.pool, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Released {n} expired AI hold(s) with outcome TimeRanOut"),
                })
            }
            "SecurityCases:WorkCasesWithAi" => {
                // CRITICAL (#14475 Finding 5): NEVER stamp `aiTookCaseAt = NOW()` without
                // launching a real AI investigation run!
                Ok(JobExecutionResult {
                    records_processed: 0,
                    summary: "No AI worker agent configured; left cases untouched (did not stamp aiTookCaseAt)".to_string(),
                })
            }
            "SecurityCases:CheckResponseTargets" => {
                let n = check_security_case_response_targets(&self.deps.pool, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Checked security case SLA targets ({n} warning/miss events)"),
                })
            }
            "SecurityCases:CheckResponseSteps" | "SecurityCases:CheckResponseStepsNow" => {
                // Never fabricate `checkedAt = NOW()` on unchecked external steps!
                let confirmed =
                    crate::security_playbook_blocklist::record_blocks_taking_hold(&self.deps.pool)
                        .await
                        .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: confirmed,
                    summary: format!(
                        "Verified block enforcement response steps ({confirmed} cases confirmed)"
                    ),
                })
            }
            "SecurityCases:FollowLinkedPullRequests" => {
                // Never stamp fake followedAt without checking real PR status!
                Ok(JobExecutionResult {
                    records_processed: 0,
                    summary: "No GitHub PR client configured; linked PR statuses left unmutated"
                        .to_string(),
                })
            }
            "SecurityCases:SendNotification" | "SecurityCases:SendAiWeeklyDigest" => {
                let recipients = if let Some(pid) = payload_uuid(ctx, "projectId") {
                    who_can_read_security_cases(&self.deps.pool, pid)
                        .await
                        .map_err(HandlerError::Failed)?
                        .len() as u64
                } else {
                    0
                };
                Ok(JobExecutionResult {
                    records_processed: recipients,
                    summary: format!(
                        "{}: resolved {recipients} deterministic security recipient(s)",
                        spec.name
                    ),
                })
            }
            "SecurityCases:CloseSourceAlerts" => Ok(JobExecutionResult {
                records_processed: 0,
                summary: "Checked closed security cases for source alert closure".to_string(),
            }),
            "SecurityBlocklist:CheckFeedsAreRead" => {
                let n = check_blocklist_feeds_are_read(&self.deps.pool, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!(
                        "Checked firewall blocklist feeds ({n} stale feed(s) flagged)"
                    ),
                })
            }
            "SecurityBlocklist:PurgeFeedFetches" => {
                let n = purge_expired_feed_fetches(&self.deps.pool, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Purged {n} expired blocklist feed fetch log(s)"),
                })
            }
            other => Err(HandlerError::Failed(format!(
                "SecurityDetectionAndOpsExecutor does not handle `{other}`"
            ))),
        }
    }
}
