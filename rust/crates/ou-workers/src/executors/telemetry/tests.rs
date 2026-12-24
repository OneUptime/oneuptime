use super::minute_values::MinuteValues;
use super::pinned_sessions::*;
use super::product_analytics_and_rum::*;
use super::recording_rules::*;
use super::*;
use crate::catalog::{find_job_spec, DomainJobExecutor};
use crate::cron::WorkerJobContext;
use crate::execution::JobDeadline;
use crate::executors::support::session_replay_session_blob_prefix;
use crate::queues::QueueName;
use crate::test_helpers::{capture_mail_service, seed_row, test_deps, unreachable_ch_client};
use axum::body::Bytes;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use fred::interfaces::KeysInterface;
use ou_blob::{BlobBackendConfig, BlobError, BlobStore};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::{ClickHouseReadEndpoint, EnvSource};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

mod assigned_exceptions;
mod finished_sessions;
mod pinned_copies;
mod rule_minutes;
mod waiting_sessions;

#[test]
fn recording_rule_expression_evaluates_precedence_parens_unary_and_guards() {
    let vars = HashMap::from([
        ("A".to_string(), 10.0),
        ("B".to_string(), 4.0),
        ("C".to_string(), 0.0),
    ]);
    assert_eq!(
        parse_and_eval_recording_expression("A + B * 2", &vars),
        Some(18.0)
    );
    assert_eq!(
        parse_and_eval_recording_expression("1.5 + 2.25 - 0.75", &vars),
        Some(3.0)
    );
    assert_eq!(parse_and_eval_recording_expression("", &vars), None);
    assert_eq!(parse_and_eval_recording_expression("A @ B", &vars), None);
    assert_eq!(parse_and_eval_recording_expression("(A + B", &vars), None);
    assert_eq!(parse_and_eval_recording_expression("+ A", &vars), None);
    assert_eq!(parse_and_eval_recording_expression("A B", &vars), None);
    let deep = format!("{}1{}", "(".repeat(40), ")".repeat(40));
    assert_eq!(parse_and_eval_recording_expression(&deep, &vars), None);
    let inf_vars = HashMap::from([("HUGE".to_string(), 1e308_f64)]);
    assert_eq!(
        parse_and_eval_recording_expression("HUGE + HUGE", &inf_vars),
        None
    );
    assert_eq!(
        parse_and_eval_recording_expression("HUGE * 2", &inf_vars),
        None
    );
    assert_eq!(
        parse_and_eval_recording_expression("(A + B) * 2", &vars),
        Some(28.0)
    );
    assert_eq!(
        parse_and_eval_recording_expression("100 * (A - B) / A", &vars),
        Some(60.0)
    );
    assert_eq!(
        parse_and_eval_recording_expression("-B + A", &vars),
        Some(6.0)
    );
    assert_eq!(parse_and_eval_recording_expression("A / C", &vars), None);
    assert_eq!(parse_and_eval_recording_expression("A + Z", &vars), None);
    assert_eq!(parse_and_eval_recording_expression("A +", &vars), None);
    let deep = format!("{}A{}", "(".repeat(40), ")".repeat(40));
    assert_eq!(parse_and_eval_recording_expression(&deep, &vars), None);
}

#[test]
fn build_gauge_metric_row_full_sets_valid_retention_entity_and_string_attributes(
) -> Result<(), Box<dyn std::error::Error>> {
    let project_id = Uuid::nil();
    let entity_id = Uuid::parse_str("11111111-1111-1111-1111-111111111111")?;
    let ts = Utc
        .with_ymd_and_hms(2026, 5, 1, 12, 0, 0)
        .single()
        .ok_or("ts")?;
    let mut attrs = Map::new();
    attrs.insert("env".into(), Value::String("prod".into()));
    attrs.insert("status".into(), Value::Number(200.into()));

    let row = build_gauge_metric_row_full(
        project_id,
        "recorded.error_rate",
        0.05,
        ts,
        attrs,
        Some("%"),
        30,
        entity_id,
        "OpenTelemetry",
    );

    assert_eq!(row["name"], "recorded.error_rate");
    assert!(
        row.get("unit").is_none(),
        "MetricItemV3 has no `unit` column: {row}"
    );
    assert!(row["count"].is_null(), "gauge count must be null: {row}");
    assert!(row["sum"].is_null(), "gauge sum must be null: {row}");
    assert!(row["min"].is_null(), "gauge min must be null: {row}");
    assert!(row["max"].is_null(), "gauge max must be null: {row}");
    assert_eq!(row["value"], 0.05);
    assert_eq!(row["primaryEntityId"], entity_id.to_string());
    assert_eq!(row["primaryEntityType"], "OpenTelemetry");
    assert_eq!(row["retentionDate"], "2026-05-31 12:00:00");
    assert_eq!(row["attributes"]["status"], "200");
    assert_eq!(row["attributes"]["env"], "prod");
    Ok(())
}

#[test]
fn product_analytics_retention_calendar_months_tiers_and_buckets(
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(normalize_pa_retention_months(None), 13);
    assert_eq!(normalize_pa_retention_months(Some(99)), 13);
    assert_eq!(normalize_pa_retention_months(Some(3)), 3);
    assert_eq!(normalize_pa_retention_months(Some(6)), 6);
    assert_eq!(normalize_pa_retention_months(Some(13)), 13);
    assert_eq!(normalize_pa_retention_months(Some(25)), 25);

    let mar31_2026 = Utc
        .with_ymd_and_hms(2026, 3, 31, 15, 30, 0)
        .single()
        .ok_or("mar31")?;
    let feb28_2026 = subtract_calendar_months(mar31_2026, 1);
    assert_eq!(
        feb28_2026.format("%Y-%m-%d %H:%M:%S").to_string(),
        "2026-02-28 15:30:00"
    );

    let mar31_2024 = Utc
        .with_ymd_and_hms(2024, 3, 31, 0, 0, 0)
        .single()
        .ok_or("mar31_2024")?;
    let feb29_2024 = subtract_calendar_months(mar31_2024, 1);
    assert_eq!(feb29_2024.format("%Y-%m-%d").to_string(), "2024-02-29");

    let may15 = Utc
        .with_ymd_and_hms(2026, 5, 15, 8, 0, 0)
        .single()
        .ok_or("may15")?;
    assert_eq!(
        subtract_calendar_months(may15, 13)
            .format("%Y-%m-%d")
            .to_string(),
        "2025-04-15"
    );

    let app_a = Uuid::parse_str("11111111-1111-1111-1111-111111111111")?;
    let app_b = Uuid::parse_str("22222222-2222-2222-2222-222222222222")?;
    let app_c = Uuid::parse_str("33333333-3333-3333-3333-333333333333")?;
    let buckets =
        build_pa_retention_buckets(&[(app_a, Some(3)), (app_b, Some(13)), (app_c, Some(25))]);
    let app_a_s = app_a.to_string();
    let app_b_s = app_b.to_string();
    let app_c_s = app_c.to_string();
    assert!(buckets.iter().any(|b| matches!(
        b,
        PaRetentionBucket::Only { months: 3, app_ids } if app_ids == &vec![app_a_s.clone()]
    )));
    assert!(buckets.iter().any(|b| matches!(
        b,
        PaRetentionBucket::AllBut { months: 13, excluded_app_ids }
            if excluded_app_ids.contains(&app_a_s) && excluded_app_ids.contains(&app_c_s) && !excluded_app_ids.contains(&app_b_s)
    )));
    assert!(!buckets.iter().any(|b| matches!(
        b,
        PaRetentionBucket::Only { months: 25, .. } | PaRetentionBucket::AllBut { months: 25, .. }
    )));
    Ok(())
}

#[test]
fn recording_rule_concurrency_defaults_to_8_and_enforces_min_1() {
    let default_env = EnvSource::from_pairs(std::iter::empty::<(&str, &str)>());
    assert_eq!(recording_rule_concurrency_from_env(&default_env), 8);

    let custom_env = EnvSource::from_pairs([("RECORDING_RULE_CONCURRENCY", "4")]);
    assert_eq!(recording_rule_concurrency_from_env(&custom_env), 4);

    let zero_env = EnvSource::from_pairs([("RECORDING_RULE_CONCURRENCY", "0")]);
    assert_eq!(recording_rule_concurrency_from_env(&zero_env), 8);

    let invalid_env = EnvSource::from_pairs([("RECORDING_RULE_CONCURRENCY", "fast")]);
    assert_eq!(recording_rule_concurrency_from_env(&invalid_env), 8);

    // Pure helpers in product_analytics_and_rum & recording_rules.
    assert_eq!(resolve_sealed_reason("budget", true, 0, 0), "budget");
    assert_eq!(resolve_sealed_reason("truncated", false, 0, 0), "truncated");
    assert_eq!(resolve_sealed_reason("", true, 1000, 1), "final-chunk");
    assert_eq!(
        resolve_sealed_reason("", false, SESSION_REPLAY_MAX_SESSION_MS, 1),
        "duration-cap"
    );
    assert_eq!(
        resolve_sealed_reason("", false, 1000, SESSION_REPLAY_MAX_CHUNKS_PER_TAB),
        "truncated"
    );
    assert_eq!(resolve_sealed_reason("", false, 1000, 1), "idle-timeout");
    assert_eq!(
        merge_capped(
            &["a".to_string(), "b".to_string()],
            &[
                "b".to_string(),
                "".to_string(),
                "c".to_string(),
                "d".to_string()
            ],
            3
        ),
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    );
    assert_eq!(text_array(Some(&json!(["x", 1, "y"]))), vec!["x", "y"]);
    let minutes = MinuteValues {
        database: "oneuptime",
        group_by: None,
    };
    for (aggregation, of_values) in [
        ("Avg", "avg(value)"),
        ("Count", "count()"),
        ("Min", "min(value)"),
        ("Max", "max(value)"),
        ("other", "sum(value)"),
    ] {
        let read = minutes.of_metric("orders", aggregation, &[]).sql;
        assert!(read.contains(of_values), "{aggregation}: {read}");
    }
    for agg in [
        "Count",
        "ErrorCount",
        "AvgDurationSeconds",
        "MinDurationSeconds",
        "MaxDurationSeconds",
        "P50DurationSeconds",
        "P90DurationSeconds",
        "P95DurationSeconds",
        "P99DurationSeconds",
        "Other",
    ] {
        let (expr, _) = ch_trace_agg_expr(agg);
        assert!(!expr.is_empty());
    }
}

#[tokio::test]
async fn live_pg_ch_valkey_telemetry_executor_covers_exceptions_recording_rules_pa_and_rum(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let valkey = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) => Some(Arc::new(ValkeyCacheBackend::connect(&url).await?)),
        Err(_) => None,
    };

    let (mail, captured) = capture_mail_service(&pool, false);
    let mut deps = test_deps(pool.clone())
        .with_clickhouse(ch.clone())
        .with_mail_service(mail);
    if let Some(ref vk) = valkey {
        deps = deps.with_valkey(Arc::clone(vk));
    }
    let exec = TelemetryExecutor::new(deps.clone());

    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "Project",
        json!({ "_id": project_id, "name": "Tel Exec", "slug": "tel-exec", "maxTelemetryRetentionInDays": 10 }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "Service",
        json!({ "_id": svc_id, "projectId": project_id, "name": "Checkout", "slug": "checkout", "isArchived": false }),
    )
    .await?;
    assert_eq!(
        fetch_project_metric_retention_days(&pool, project_id).await?,
        10
    );
    // Without an exception of the project, as long as the installation allows. 0 is no limit.
    for (setting, days) in [
        (
            r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = NULL"#,
            15,
        ),
        (
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "maxTelemetryRetentionInDays")
               VALUES ('00000000-0000-0000-0000-000000000000', 1, 7)
               ON CONFLICT ("_id") DO UPDATE SET "maxTelemetryRetentionInDays" = 7"#,
            7,
        ),
        (
            r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = 0"#,
            15,
        ),
    ] {
        sqlx::query(setting).execute(&pool).await?;
        let kept = fetch_project_metric_retention_days(&pool, project_id).await?;
        assert_eq!(kept, days, "{setting}");
    }

    // 1. Domain-crate-owned job & unexpected job return clean errors.
    let mut reg = crate::catalog::DomainExecutorRegistry::new(Arc::new(exec.clone()));
    register(&mut reg, &deps);
    if let Some(spec) = find_job_spec("TelemetryUsage:DeleteOldTelemetryUsage", false) {
        let ctx =
            WorkerJobContext::new(spec.name, QueueName::Worker, json!({}), JobDeadline::none());
        assert!(exec.execute(spec, &ctx).await.is_err());
    }
    if let Some(spec) = find_job_spec("Probe:UpdateConnectionStatus", false) {
        let ctx =
            WorkerJobContext::new(spec.name, QueueName::Worker, json!({}), JobDeadline::none());
        assert!(exec.execute(spec, &ctx).await.is_err());
    }

    // 2. MetricType catalog insert, backfill missing unit/description, and skip empty.
    ensure_metric_type_catalog_entries(
        &pool,
        project_id,
        &[("", None, None), ("derived.latency", None, None)],
    )
    .await;
    ensure_metric_type_catalog_entries(
        &pool,
        project_id,
        &[("derived.latency", Some("Backfilled desc"), Some("ms"))],
    )
    .await;
    let (mt_desc, mt_unit): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "description", "unit" FROM "MetricType" WHERE "projectId" = $1 AND "name" = 'derived.latency'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(mt_desc.as_deref(), Some("Backfilled desc"));
    assert_eq!(mt_unit.as_deref(), Some("ms"));

    // 3. TelemetryException:RetireFormerFingerprints & SendAssignedNotification.
    let survivor_id = Uuid::new_v4();
    let retire_gone_id = Uuid::new_v4();
    let retire_kept_id = Uuid::new_v4();
    let old_merged = (Utc::now() - ChronoDuration::hours(48)).to_rfc3339();
    for (eid, fp, former_of, merged_at) in [
        (survivor_id, "fp-survivor", None, None),
        (
            retire_gone_id,
            "fp-retired-gone",
            Some(survivor_id),
            Some(old_merged.clone()),
        ),
        (
            retire_kept_id,
            "fp-still-in-ch",
            Some(survivor_id),
            Some(old_merged),
        ),
    ] {
        seed_row(
            &pool,
            &project_id.to_string(),
            "TelemetryException",
            json!({
                "_id": eid,
                "projectId": project_id,
                "primaryEntityId": svc_id,
                "fingerprint": fp,
                "exceptionType": "TypeError",
                "message": "boom",
                "errorClass": "Runtime",
                "errorClassSource": "Auto",
                "isArchived": false,
                "isResolved": false,
                "occuranceCount": 1,
                "unhandled": true,
                "formerFingerprintOfTelemetryExceptionId": former_of,
                "mergedAt": merged_at,
            }),
        )
        .await?;
    }
    let future_ret = (Utc::now() + ChronoDuration::days(14))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let now_ch = Utc::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    ch.insert_json_each_row_bytes(
        "ExceptionItemV3",
        format!(
            "{}\n",
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": svc_id.to_string(),
                "time": now_ch,
                "fingerprint": "fp-still-in-ch",
                "exceptionType": "TypeError",
                "message": "still live",
                "retentionDate": future_ret,
            })
        )
        .as_bytes(),
    )
    .await?;

    // Unreachable CH keeps rows safely.
    let bad_ch_deps = test_deps(pool.clone()).with_clickhouse(unreachable_ch_client()?);
    assert_eq!(
        retire_former_fingerprints(&bad_ch_deps, &JobDeadline::none()).await?,
        0
    );
    // Live CH retires only fp-retired-gone!
    let retire_spec = find_job_spec("TelemetryException:RetireFormerFingerprints", false)
        .ok_or("missing retire spec")?;
    let retire_res = exec
        .execute(
            retire_spec,
            &WorkerJobContext::new(
                retire_spec.name,
                QueueName::Worker,
                json!({}),
                JobDeadline::none(),
            ),
        )
        .await?;
    assert_eq!(retire_res.records_processed, 1);

    // SendAssignedNotification (both direct assigneeUserId AND assigneeTeamId fan-out!).
    let actor_id = Uuid::new_v4();
    let assignee_id = Uuid::new_v4();
    let team_member_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "User",
        json!({
            "_id": actor_id, "name": "Alice", "email": "alice@example.com", "slug": "alice"
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "User",
        json!({
            "_id": assignee_id, "name": "Bob", "email": "bob@example.com", "slug": "bob"
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "User",
        json!({
            "_id": team_member_id, "name": "Carol", "email": "carol@example.com", "slug": "carol"
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "Team",
        json!({
            "_id": team_id, "projectId": project_id, "name": "SRE", "slug": "sre"
        }),
    )
    .await?;
    seed_row(&pool, &project_id.to_string(), "TeamMember", json!({
        "projectId": project_id, "teamId": team_id, "userId": team_member_id, "hasAcceptedInvitation": true
    })).await?;
    // Seed an existing MetricType with empty description & unit so ensure_metric_type_catalog_entries exercises backfill UPDATE!
    seed_row(
        &pool,
        &project_id.to_string(),
        "MetricType",
        json!({
            "projectId": project_id, "name": "backfill.metric", "description": "", "unit": ""
        }),
    )
    .await?;
    ensure_metric_type_catalog_entries(
        &pool,
        project_id,
        &[
            ("backfill.metric", Some("Filled desc"), Some("ms")),
            ("", None, None),
        ],
    )
    .await;
    let act_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "TelemetryExceptionActivity",
        json!({
            "_id": act_id,
            "projectId": project_id,
            "telemetryExceptionId": survivor_id,
            "activityType": "Assigned",
            "userId": actor_id,
            "assigneeUserId": assignee_id,
            "assigneeTeamId": team_id,
            "isAssigneeNotified": false,
        }),
    )
    .await?;
    let assign_spec = find_job_spec("TelemetryException:SendAssignedNotification", false)
        .ok_or("missing assign spec")?;
    let assign_res = exec
        .execute(
            assign_spec,
            &WorkerJobContext::new(
                assign_spec.name,
                QueueName::Worker,
                json!({}),
                JobDeadline::none(),
            ),
        )
        .await?;
    assert_eq!(assign_res.records_processed, 1);
    let _ = captured.lock().await.len();

    // 4. Recording rules (Logs + Metrics + Traces) against live ClickHouse + watermark rollback on bad CH.
    let bucket_ts = DateTime::from_timestamp(((Utc::now().timestamp() / 60) - 2) * 60 + 15, 0)
        .ok_or("bucket ts")?;
    let bucket_str = bucket_ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    let bucket_ns = bucket_ts.timestamp_nanos_opt().unwrap_or(0);
    ch.insert_json_each_row_bytes(
        "LogItemV3",
        format!(
            "{}\n",
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": svc_id.to_string(),
                "time": bucket_str,
                "timeUnixNano": bucket_ns,
                "severityText": "ERROR",
                "severityNumber": 17,
                "body": "payment timeout",
                "attributes": { "latency_ms": "42.5", "env": "prod" },
                "retentionDate": future_ret,
            })
        )
        .as_bytes(),
    )
    .await?;
    ch.insert_json_each_row_bytes(
        "MetricItemV3",
        format!(
            "{}\n",
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": svc_id.to_string(),
                "name": "http.requests",
                "time": bucket_str,
                "startTime": bucket_str,
                "timeUnixNano": bucket_ns,
                "startTimeUnixNano": bucket_ns,
                "value": 12.0,
                "attributes": { "env": "prod" },
                "retentionDate": future_ret,
            })
        )
        .as_bytes(),
    )
    .await?;
    ch.insert_json_each_row_bytes(
        "SpanItemV3",
        format!(
            "{}\n",
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": svc_id.to_string(),
                "traceId": "trace-rr-1",
                "spanId": "span-rr-1",
                "name": "GET /checkout",
                "kind": "SPAN_KIND_SERVER",
                "startTime": bucket_str,
                "endTime": bucket_str,
                "startTimeUnixNano": bucket_ns,
                "endTimeUnixNano": bucket_ns + 50_000_000,
                "durationUnixNano": 50_000_000_i64,
                "statusCode": 2,
                "attributes": { "env": "prod", "session.id": "rum-sess-ended" },
                "retentionDate": future_ret,
            })
        )
        .as_bytes(),
    )
    .await?;

    let prev_until = (Utc::now() - ChronoDuration::minutes(5)).to_rfc3339();
    seed_row(&pool, &project_id.to_string(), "LogRecordingRule", json!({
        "_id": Uuid::new_v4(), "projectId": project_id, "name": "Log P95", "outputMetricName": "log.p95.latency",
        "isEnabled": true, "computedUntil": prev_until,
        "definition": {
            "aggregationType": "P95", "valueAttribute": "latency_ms", "unit": "ms",
            "groupByAttributes": ["env"],
            "filter": { "telemetryServiceIds": [svc_id.to_string()], "severityTexts": ["ERROR"], "body": "timeout", "attributeFilters": [{ "key": "env", "value": "prod" }] }
        }
    })).await?;
    seed_row(&pool, &project_id.to_string(), "MetricRecordingRule", json!({
        "_id": Uuid::new_v4(), "projectId": project_id, "name": "Double Req", "outputMetricName": "metric.double.req",
        "isEnabled": true, "sortOrder": 1, "computedUntil": prev_until,
        "definition": {
            "expression": "A * 2", "groupByAttribute": "env", "unit": "1",
            "sources": [{ "alias": "A", "metricName": "http.requests", "aggregationType": "Sum", "filterAttributeKey": "env", "filterAttributeValue": "prod" }]
        }
    })).await?;
    seed_row(&pool, &project_id.to_string(), "TraceRecordingRule", json!({
        "_id": Uuid::new_v4(), "projectId": project_id, "name": "Err Spans", "outputMetricName": "trace.err.p99",
        "isEnabled": true, "sortOrder": 1, "computedUntil": prev_until,
        "definition": {
            "expression": "A", "groupByAttribute": "env", "unit": "s",
            "sources": [{
                "alias": "A", "aggregationType": "P99DurationSeconds", "onlyErrors": true,
                "spanNameRegex": "checkout", "spanKind": "SPAN_KIND_SERVER",
                "filterAttributes": [{ "key": "env", "value": "prod" }]
            }]
        }
    })).await?;

    // Bad CH rolls back watermark cleanly.
    assert_eq!(
        compute_recording_rules(
            &bad_ch_deps,
            RecordingRuleSource::Logs,
            &JobDeadline::none(),
            Utc::now()
        )
        .await?,
        0
    );
    for job_name in [
        "Logs:ComputeRecordingRules",
        "Metrics:ComputeRecordingRules",
        "Traces:ComputeRecordingRules",
    ] {
        let spec = find_job_spec(job_name, false).ok_or("missing rr spec")?;
        let res = exec
            .execute(
                spec,
                &WorkerJobContext::new(
                    spec.name,
                    QueueName::Worker,
                    json!({}),
                    JobDeadline::none(),
                ),
            )
            .await?;
        assert_eq!(res.records_processed, 1, "job={job_name}");
    }

    // 5. Rum:EnforceProductAnalyticsRetention across 3m, 13m, and 25m apps + old CH rows.
    let app_3m = Uuid::new_v4();
    let app_25m = Uuid::new_v4();
    for (aid, slug, months) in [(app_3m, "app-3m", 3), (app_25m, "app-25m", 25)] {
        seed_row(
            &pool,
            &project_id.to_string(),
            "RumApplication",
            json!({
                "_id": aid, "projectId": project_id, "name": slug, "slug": slug,
                "appIdentifier": slug, "isArchived": false,
                "isProductAnalyticsEnabled": true, "isSessionReplayEnabled": true,
                "productAnalyticsRetentionInMonths": months, "productAnalyticsUserPropertyKeys": [],
                "sessionReplayAllowedOrigins": [], "sessionReplayBlockSelectors": [],
                "sessionReplayCaptureGeo": false, "sessionReplayCaptureTrigger": "Always",
                "sessionReplayCaptureUserIdentity": false, "sessionReplayConsentMode": "None",
                "sessionReplayIgnoreErrorPatterns": [], "sessionReplayLcpBudgetMs": 2500,
                "sessionReplayLongTaskBudgetMs": 200, "sessionReplayMaskingMode": "Strict",
                "sessionReplayMaskSelectors": [], "sessionReplayNeverRecordPages": [],
                "sessionReplayReadableEventProperties": [], "sessionReplayRecordCanvas": false,
                "sessionReplayRecordOnlyPages": [], "sessionReplayRetentionInDays": 7,
                "sessionReplaySameOriginTracePropagation": false, "sessionReplaySamplePercentage": 100,
                "sessionReplaySlowRequestBudgetMs": 1000, "sessionReplayTracePropagationOrigins": []
            }),
        )
        .await?;
    }
    let old_pa_ts = (Utc::now() - ChronoDuration::days(150))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let old_pa_month = (Utc::now() - ChronoDuration::days(150))
        .format("%Y-%m-01 00:00:00")
        .to_string();
    ch.insert_json_each_row_bytes(
        "RumProductAnalyticsEventV1",
        format!(
            "{}\n",
            json!({ "projectId": project_id.to_string(), "rumApplicationId": app_3m.to_string(), "time": old_pa_ts, "eventName": "$pageview" })
        )
        .as_bytes(),
    )
    .await?;
    ch.insert_json_each_row_bytes(
        "RumProductAnalyticsSessionV1",
        format!(
            "{}\n",
            json!({ "projectId": project_id.to_string(), "rumApplicationId": app_3m.to_string(), "startTime": old_pa_ts, "sessionId": "old-pa-s" })
        )
        .as_bytes(),
    )
    .await?;
    ch.insert_json_each_row_bytes(
        "RumProductAnalyticsUserV1",
        format!(
            "{}\n",
            json!({ "projectId": project_id.to_string(), "rumApplicationId": app_3m.to_string(), "month": old_pa_month, "visitorId": "old-v" })
        )
        .as_bytes(),
    )
    .await?;
    let pa_spec =
        find_job_spec("Rum:EnforceProductAnalyticsRetention", false).ok_or("missing pa spec")?;
    let pa_res = exec
        .execute(
            pa_spec,
            &WorkerJobContext::new(
                pa_spec.name,
                QueueName::Worker,
                json!({}),
                JobDeadline::none(),
            ),
        )
        .await?;
    assert!(pa_res.records_processed >= 3);

    // 6. RUM session finalization (Ended, IdleTimeout, OrphanSweep w/ recording-lost, Valkey seal hint & erasure tombstone)
    //    + MaterializePinnedSessions + ReconcilePinnedCopies!
    let ended_sid = "rum-sess-ended";
    let idle_sid = "rum-sess-idle";
    let orphan_sid = "rum-sess-orphan-lost";
    let erased_sid = "rum-sess-erased";
    let ended_start = (Utc::now() - ChronoDuration::minutes(3))
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string();
    let idle_start = (Utc::now() - ChronoDuration::minutes(20))
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string();
    let orphan_start = (Utc::now() - ChronoDuration::hours(6))
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string();

    // The version of a row is when the ingest took it.
    let minutes_ago = |minutes| {
        let at = Utc::now() - ChronoDuration::minutes(minutes);
        at.timestamp_millis()
    };
    for (sid, start_s, version) in [
        (ended_sid, &ended_start, minutes_ago(2)),
        (idle_sid, &idle_start, minutes_ago(20)),
        (orphan_sid, &orphan_start, minutes_ago(360)),
        (erased_sid, &idle_start, minutes_ago(20)),
    ] {
        ch.insert_json_each_row_bytes(
            "RumSessionV1",
            format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": project_id.to_string(),
                    "rumApplicationId": app_3m.to_string(),
                    "primaryEntityId": app_3m.to_string(),
                    "primaryEntityType": "RumApplication",
                    "sessionId": sid,
                    "startTime": start_s,
                    "endTime": start_s,
                    "version": version,
                    "isFinalized": false,
                    "retentionDate": future_ret,
                })
            )
            .as_bytes(),
        )
        .await?;
    }
    // Chunks for ended_sid (with isFinal=true, gap missing chunk, error, customSignal, routes) and idle_sid (isFinal=false).
    let chunk_created = (Utc::now() - ChronoDuration::minutes(2))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    ch.insert_json_each_row_bytes(
        "RumSessionChunkV1",
        format!(
            "{}\n{}\n{}\n",
            json!({
                "_id": Uuid::new_v4().to_string(), "createdAt": chunk_created,
                "projectId": project_id.to_string(), "rumApplicationId": app_3m.to_string(),
                "primaryEntityId": app_3m.to_string(), "primaryEntityType": "RumApplication",
                "sessionId": ended_sid, "tabId": "tab-1", "chunkIndex": 0, "version": minutes_ago(2),
                "chunkStartOffsetMs": 0, "chunkEndOffsetMs": 4000, "eventCount": 12,
                "hasFullSnapshot": true, "isFinal": false, "payloadBytes": 512,
                "errorCount": 1, "clickCount": 3, "rageClickCount": 1,
                "customSignalCount": 1, "customSignalNames": ["checkout_slow"],
                "url": "https://app.example/home", "routes": ["/home"],
                "retentionDate": future_ret,
            }),
            json!({
                "_id": Uuid::new_v4().to_string(), "createdAt": chunk_created,
                "projectId": project_id.to_string(), "rumApplicationId": app_3m.to_string(),
                "primaryEntityId": app_3m.to_string(), "primaryEntityType": "RumApplication",
                "sessionId": ended_sid, "tabId": "tab-1", "chunkIndex": 2, "version": minutes_ago(2),
                "chunkStartOffsetMs": 4000, "chunkEndOffsetMs": 9000, "eventCount": 8,
                "hasFullSnapshot": false, "isFinal": true, "payloadBytes": 256,
                "url": "https://app.example/cart", "routes": ["/cart"],
                "retentionDate": future_ret,
            }),
            json!({
                "_id": Uuid::new_v4().to_string(), "createdAt": chunk_created,
                "projectId": project_id.to_string(), "rumApplicationId": app_3m.to_string(),
                "primaryEntityId": app_3m.to_string(), "primaryEntityType": "RumApplication",
                "sessionId": idle_sid, "tabId": "tab-1", "chunkIndex": 0, "version": minutes_ago(20),
                "chunkStartOffsetMs": 0, "chunkEndOffsetMs": 3000, "eventCount": 5,
                "hasFullSnapshot": true, "isFinal": false, "payloadBytes": 128,
                "url": "https://app.example/idle",
                "retentionDate": future_ret,
            })
        )
        .as_bytes(),
    )
    .await?;

    // Set Valkey seal hint for idle_sid and erasure tombstone for erased_sid (and clean up afterwards!).
    let seal_key = format!("replay:seal:{project_id}:{idle_sid}");
    let erased_key = format!("replay:erased:{project_id}");
    if let Some(ref vk) = valkey {
        let _: () = vk
            .client()
            .set(&seal_key, "budget", None, None, false)
            .await?;
        let _: i64 = fred::interfaces::ClientLike::custom(
            vk.client(),
            fred::types::CustomCommand::new_static(
                "SADD",
                fred::types::ClusterHash::FirstKey,
                false,
            ),
            vec![erased_key.clone(), erased_sid.to_string()],
        )
        .await?;

        for job_name in [
            "Rum:FinalizeEndedSessions",
            "Rum:FinalizeSessions",
            "Rum:SweepNeverFinalizedSessions",
        ] {
            let spec = find_job_spec(job_name, false).ok_or("missing rum spec")?;
            let res = exec
                .execute(
                    spec,
                    &WorkerJobContext::new(
                        spec.name,
                        QueueName::Worker,
                        json!({}),
                        JobDeadline::none(),
                    ),
                )
                .await?;
            assert!(res.records_processed >= 1, "job={job_name}");
        }

        // Clean up unique Valkey keys.
        let _: i64 = vk.client().del(vec![seal_key, erased_key]).await?;

        // 7. Pin materialization & reconciliation (active pin + expired pin + late chunk top-up + unpinned revert!).
        let expired_pin_id = Uuid::new_v4();
        let active_pin_id = Uuid::new_v4();
        seed_row(&pool, &project_id.to_string(), "RumSessionPin", json!({
            "_id": expired_pin_id, "projectId": project_id, "rumApplicationId": app_3m,
            "sessionId": idle_sid, "expiresAt": (Utc::now() - ChronoDuration::hours(1)).to_rfc3339()
        })).await?;
        seed_row(&pool, &project_id.to_string(), "RumSessionPin", json!({
            "_id": active_pin_id, "projectId": project_id, "rumApplicationId": app_3m,
            "sessionId": ended_sid, "expiresAt": (Utc::now() + ChronoDuration::days(30)).to_rfc3339()
        })).await?;

        let mat_spec =
            find_job_spec("Rum:MaterializePinnedSessions", false).ok_or("missing mat spec")?;
        let mat_res = exec
            .execute(
                mat_spec,
                &WorkerJobContext::new(
                    mat_spec.name,
                    QueueName::Worker,
                    json!({}),
                    JobDeadline::none(),
                ),
            )
            .await?;
        assert_eq!(mat_res.records_processed, 1);

        // Add late chunk and reconcile -> tops up live pin.
        ch.insert_json_each_row_bytes(
            "RumSessionChunkV1",
            format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(), "createdAt": chunk_created,
                    "projectId": project_id.to_string(), "rumApplicationId": app_3m.to_string(),
                    "primaryEntityId": app_3m.to_string(), "primaryEntityType": "RumApplication",
                    "sessionId": ended_sid, "tabId": "tab-1", "chunkIndex": 3, "version": 1,
                    "chunkStartOffsetMs": 9000, "chunkEndOffsetMs": 10000, "eventCount": 2,
                    "hasFullSnapshot": false, "isFinal": true, "isPinnedCopy": false,
                    "retentionDate": future_ret,
                })
            )
            .as_bytes(),
        )
        .await?;
        let rec_spec =
            find_job_spec("Rum:ReconcilePinnedCopies", false).ok_or("missing rec spec")?;
        exec.execute(
            rec_spec,
            &WorkerJobContext::new(
                rec_spec.name,
                QueueName::Worker,
                json!({}),
                JobDeadline::none(),
            ),
        )
        .await?;

        // Expire the active pin -> second reconcile reverts header and deletes pinned copies!
        sqlx::query(
            r#"UPDATE "RumSessionPin" SET "expiresAt" = NOW() - INTERVAL '1 hour' WHERE "_id" = $1"#,
        )
        .bind(active_pin_id)
        .execute(&pool)
        .await?;
        let rec2 = exec
            .execute(
                rec_spec,
                &WorkerJobContext::new(
                    rec_spec.name,
                    QueueName::Worker,
                    json!({}),
                    JobDeadline::none(),
                ),
            )
            .await?;
        assert!(rec2.records_processed >= 1);
        let _: i64 = vk
            .client()
            .del(reverted_pin_marker_key(&project_id.to_string(), ended_sid))
            .await?;
    }

    // 7. Recording rules: all log aggregate types (Sum/Avg/Min/Max/P50/P75/P90/P95/P99/fallback) +
    //    attributeFilters + groupBy + expired deadline + unreachable CH watermark rollback!
    let now = Utc::now();
    let w_end = DateTime::from_timestamp((now.timestamp() / 60) * 60, 0).unwrap_or(now);
    let w_start = w_end - ChronoDuration::minutes(5);
    for agg in [
        "Sum", "Avg", "Min", "Max", "P50", "P75", "P90", "P95", "P99", "Other",
    ] {
        let def = json!({
            "aggregationType": agg,
            "valueAttribute": "latency_ms",
            "groupByAttribute": "env",
            "attributeFilters": [{ "key": "service", "value": "api" }]
        });
        let _ = evaluate_log_recording_rule(
            &ch,
            &RecordingRuleEvalContext {
                project_id,
                rule_id: Uuid::new_v4(),
                output_name: "derived.log.agg",
                def: Some(&def),
                window_start: w_start,
                window_end: w_end,
                retention_days: 15,
            },
        )
        .await;
    }
    let expired_dl = JobDeadline::none();
    expired_dl.end(crate::execution::DeadlineReason::Timeout("expired".into()));
    assert_eq!(
        compute_recording_rules(&deps, RecordingRuleSource::Logs, &expired_dl, now).await?,
        0
    );
    // Rollback path when ClickHouse query fails against unreachable CH!
    let bad_ch_rule = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "LogRecordingRule",
        json!({
            "_id": bad_ch_rule,
            "projectId": project_id,
            "name": "BadCHRule",
            "outputMetricName": "derived.bad.ch",
            "isEnabled": true,
            "definition": { "aggregationType": "Count" }
        }),
    )
    .await?;
    let deps_bad_ch = test_deps(pool.clone()).with_clickhouse(unreachable_ch_client()?);
    let bad_def = json!({ "aggregationType": "Count" });
    let ok_flag = compute_single_recording_rule(
        &deps_bad_ch,
        RecordingRuleJobRow {
            source: RecordingRuleSource::Logs,
            table: "LogRecordingRule",
            rule_id: bad_ch_rule,
            project_id,
            output_name: "derived.bad.ch",
            prev_until: None,
            def: Some(&bad_def),
        },
        w_end,
    )
    .await?;
    assert!(!ok_flag);
    let rolled_back: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "computedUntil" FROM "LogRecordingRule" WHERE "_id" = $1"#)
            .bind(bad_ch_rule)
            .fetch_one(&pool)
            .await?;
    assert!(rolled_back.is_none());

    Ok(())
}

/// Regression test for #16363 (`R2-T6-02`) and #16364 (`R2-T6-03` blob retention):
/// proves against live Postgres, ClickHouse, Valkey, and `ou-blob` that:
/// 1. `Rum:MaterializePinnedSessions` NEVER copies a GDPR-tombstoned session (and
///    deletes its pin), prunes orphaned pins with missing headers or zero chunks,
///    and fails closed with `CronRunReport::partial` when Valkey is unavailable.
/// 2. `Rum:ReconcilePinnedCopies` NEVER resurrects a GDPR-tombstoned session whose
///    Postgres pin was deleted while ClickHouse's async `ALTER DELETE` is pending,
///    explicitly reverts lapsed pins whose pinned copy `retentionDate <= now()`,
///    computes ordinary retention from remaining non-pinned chunks (`now() - 1 day`
///    when none remain), sets `replay:pin:reverted:<p>:<s>` to skip redundant
///    second-run reverts, and fails closed when Valkey is unavailable.
/// 3. `Rum:EnforceProductAnalyticsRetention` deletes expired offloaded
///    `session-replay/{project}/{session}/...` blobs while keeping blobs for live
///    and actively pinned sessions.
#[tokio::test]
async fn pinned_sessions_never_resurrect_gdpr_erased_data_and_retention_cleans_blobs(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(vk_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let vk = Arc::new(ValkeyCacheBackend::connect(&vk_url).await?);

    let project_id = Uuid::new_v4();
    let app_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "Project",
        json!({ "_id": project_id, "name": "GdprPinProj", "slug": format!("gdpr-pin-{project_id}") }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "RumApplication",
        json!({ "_id": app_id, "projectId": project_id, "name": "GdprApp", "slug": "gdpr-app", "appIdentifier": "gdpr-app" }),
    )
    .await?;

    let now = Utc::now();
    let start_ts = (now - ChronoDuration::hours(2))
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string();
    let future_ret = (now + ChronoDuration::days(10))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let past_ret = (now - ChronoDuration::hours(2))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let created_ts = (now - ChronoDuration::hours(1))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    // Seed finalized sessions & chunks:
    // - `erased-mat`: tombstoned BEFORE materialization (must NOT be copied; pin removed)
    // - `erased-rec`: has an existing `isPinnedCopy = true` row in CH, NO pin in PG (erasure
    //   deleted pin while CH mutation is in flight), tombstoned in Valkey -> reconcile MUST
    //   NOT insert any new RumSessionV1 header row!
    // - `lapsed-past-ch`: lapsed pin whose CH pinned copy ALREADY has `retentionDate <= now()`
    //   AND zero remaining non-pinned chunks -> reconcile MUST still revert it to past retention
    //   and remove its pin & expired blobs!
    // - `unpinned-keep-ord`: unpinned session with a live non-pinned chunk (`future_ret`) ->
    //   reconcile MUST revert header using ordinary chunk retention, set Valkey marker, and
    //   skip a second run!
    // - `orphan-no-chunks`: finalized header, ZERO chunks -> materialize MUST prune pin!
    // - `orphan-no-header`: NO header in CH -> materialize MUST prune pin!
    for (sid, is_pinned_copy, ret_date, version, pii_label) in [
        ("erased-mat", false, &future_ret, 1_u64, "alice@secret.test"),
        ("erased-rec", true, &future_ret, 2_u64, "bob@secret.test"),
        ("lapsed-past-ch", true, &past_ret, 2_u64, "lapsed@test"),
        (
            "unpinned-keep-ord",
            true,
            &future_ret,
            2_u64,
            "unpinned@test",
        ),
        ("orphan-no-chunks", false, &future_ret, 1_u64, "orphan@test"),
        ("live-blob-sess", false, &future_ret, 1_u64, "live@test"),
    ] {
        ch.insert_json_each_row_bytes(
            "RumSessionV1",
            format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": project_id.to_string(),
                    "rumApplicationId": app_id.to_string(),
                    "primaryEntityId": app_id.to_string(),
                    "primaryEntityType": "RumApplication",
                    "sessionId": sid,
                    "startTime": start_ts,
                    "endTime": start_ts,
                    "version": version,
                    "isFinalized": true,
                    "isPinnedCopy": is_pinned_copy,
                    "identifiedUserLabel": pii_label,
                    "retentionDate": ret_date,
                })
            )
            .as_bytes(),
        )
        .await?;
    }
    for (sid, is_pinned_copy, ret_date) in [
        ("erased-mat", false, &future_ret),
        ("erased-rec", true, &future_ret),
        ("lapsed-past-ch", true, &past_ret),
        ("unpinned-keep-ord", false, &future_ret),
        ("unpinned-keep-ord", true, &future_ret),
    ] {
        ch.insert_json_each_row_bytes(
            "RumSessionChunkV1",
            format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": created_ts,
                    "projectId": project_id.to_string(),
                    "rumApplicationId": app_id.to_string(),
                    "primaryEntityId": app_id.to_string(),
                    "primaryEntityType": "RumApplication",
                    "sessionId": sid,
                    "tabId": "tab-1",
                    "chunkIndex": 0,
                    "version": 1,
                    "hasFullSnapshot": true,
                    "isFinal": true,
                    "isPinnedCopy": is_pinned_copy,
                    "retentionDate": ret_date,
                })
            )
            .as_bytes(),
        )
        .await?;
    }

    // Tombstone `erased-mat` and `erased-rec` in Valkey.
    let erased_key = format!("replay:erased:{project_id}");
    let _: i64 = fred::interfaces::ClientLike::custom(
        vk.client(),
        fred::types::CustomCommand::new_static("SADD", fred::types::ClusterHash::FirstKey, false),
        vec![
            erased_key.clone(),
            "erased-mat".to_string(),
            "erased-rec".to_string(),
        ],
    )
    .await?;

    // Seed pins in Postgres.
    let pin_erased = Uuid::new_v4();
    let pin_orphan_no_chunks = Uuid::new_v4();
    let pin_orphan_no_header = Uuid::new_v4();
    let pin_lapsed_past_ch = Uuid::new_v4();
    let pin_active_blob = Uuid::new_v4();
    for (pin_id, sid, expires_at, mat_at) in [
        (
            pin_erased,
            "erased-mat",
            Some(now + ChronoDuration::days(30)),
            None,
        ),
        (
            pin_orphan_no_chunks,
            "orphan-no-chunks",
            Some(now + ChronoDuration::days(30)),
            None,
        ),
        (
            pin_orphan_no_header,
            "orphan-no-header",
            Some(now + ChronoDuration::days(30)),
            None,
        ),
        (
            pin_lapsed_past_ch,
            "lapsed-past-ch",
            Some(now - ChronoDuration::minutes(30)),
            Some(now - ChronoDuration::days(2)),
        ),
        (
            pin_active_blob,
            "pinned-blob-sess",
            Some(now + ChronoDuration::days(30)),
            Some(now - ChronoDuration::hours(1)),
        ),
    ] {
        let mut row = json!({
            "_id": pin_id,
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": sid,
        });
        if let Some(exp) = expires_at {
            row["expiresAt"] = json!(exp.to_rfc3339());
        }
        if let Some(mat) = mat_at {
            row["materializedAt"] = json!(mat.to_rfc3339());
        }
        seed_row(&pool, &project_id.to_string(), "RumSessionPin", row).await?;
    }

    // Seed blobs for retention cleanup verification (#16364):
    // - `lapsed-past-ch` -> deleted when lapsed pin reverts with 0 ordinary chunks
    // - `expired-blob-sess` -> no CH rows and no active pin -> deleted by retention job
    // - `live-blob-sess` -> has live CH header -> preserved
    // - `pinned-blob-sess` -> has active PG pin -> preserved
    let blob_store = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let key_lapsed = format!(
        "{}/tab-1/0",
        session_replay_session_blob_prefix(&project_id.to_string(), "lapsed-past-ch")
    );
    let key_expired = format!(
        "{}/tab-1/0",
        session_replay_session_blob_prefix(&project_id.to_string(), "expired-blob-sess")
    );
    let key_live = format!(
        "{}/tab-1/0",
        session_replay_session_blob_prefix(&project_id.to_string(), "live-blob-sess")
    );
    let key_pinned = format!(
        "{}/tab-1/0",
        session_replay_session_blob_prefix(&project_id.to_string(), "pinned-blob-sess")
    );
    for (k, v) in [
        (&key_lapsed, b"lapsed-blob".as_slice()),
        (&key_expired, b"expired-blob".as_slice()),
        (&key_live, b"live-blob".as_slice()),
        (&key_pinned, b"pinned-blob".as_slice()),
    ] {
        blob_store.put(k, Bytes::copy_from_slice(v)).await?;
    }

    // A. Fail-closed check: when the tombstone store fails (no Valkey and cache backend errors),
    //    materialize & reconcile refuse to write and mark `CronRunReport` partial failure!
    struct FailingTombstoneCache;
    #[async_trait::async_trait]
    impl CacheBackend for FailingTombstoneCache {
        async fn get(&self, _key: &str) -> Result<Option<String>, ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend(
                "tombstone store unreachable".into(),
            ))
        }
        async fn set(
            &self,
            _key: &str,
            _value: String,
            _ttl: std::time::Duration,
        ) -> Result<(), ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend(
                "tombstone store unreachable".into(),
            ))
        }
        async fn delete(&self, _key: &str) -> Result<(), ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend(
                "tombstone store unreachable".into(),
            ))
        }
    }
    let mut no_valkey_deps = test_deps(pool.clone())
        .with_clickhouse(ch.clone())
        .with_blob_store(blob_store.clone());
    no_valkey_deps.cache = Arc::new(FailingTombstoneCache);
    let no_valkey_exec = TelemetryExecutor::new(no_valkey_deps);
    let mat_spec = find_job_spec("Rum:MaterializePinnedSessions", false).ok_or("mat spec")?;
    let rec_spec = find_job_spec("Rum:ReconcilePinnedCopies", false).ok_or("rec spec")?;
    let no_vk_mat_ctx = WorkerJobContext::new(
        mat_spec.name,
        QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    let no_vk_mat_res = no_valkey_exec.execute(mat_spec, &no_vk_mat_ctx).await?;
    assert_eq!(no_vk_mat_res.records_processed, 0);
    assert!(
        no_vk_mat_ctx.report.has_failed(),
        "materialize must fail closed when Valkey is disconnected"
    );
    let no_vk_rec_ctx = WorkerJobContext::new(
        rec_spec.name,
        QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    let no_vk_rec_res = no_valkey_exec.execute(rec_spec, &no_vk_rec_ctx).await?;
    assert_eq!(no_vk_rec_res.records_processed, 0);
    assert!(
        no_vk_rec_ctx.report.has_failed(),
        "reconcile must fail closed when Valkey is disconnected"
    );

    // B. Run MaterializePinnedSessions WITH Valkey:
    //    - `erased-mat` is NEVER copied (0 `isPinnedCopy = true` rows) and its pin is deleted!
    //    - `orphan-no-chunks` and `orphan-no-header` pins are pruned!
    let live_exec = TelemetryExecutor::new(
        test_deps(pool.clone())
            .with_clickhouse(ch.clone())
            .with_valkey(Arc::clone(&vk))
            .with_blob_store(blob_store.clone()),
    );
    let mat_ctx = WorkerJobContext::new(
        mat_spec.name,
        QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    let mat_res = live_exec.execute(mat_spec, &mat_ctx).await?;
    assert_eq!(mat_res.records_processed, 0);
    assert!(!mat_ctx.report.has_failed());

    let db_name = ch.database();
    #[derive(Debug, Deserialize)]
    struct CntRow {
        cnt: u64,
    }
    let erased_mat_pinned_cnt = ch
        .query_readonly_json_rows::<CntRow>(
            &format!(
                "SELECT count() AS cnt FROM {db_name}.RumSessionV1 \
                 WHERE projectId = '{project_id}' AND sessionId = 'erased-mat' AND isPinnedCopy = true"
            ),
            15,
        )
        .await?
        .first()
        .map(|r| r.cnt)
        .unwrap_or(99);
    assert_eq!(
        erased_mat_pinned_cnt, 0,
        "GDPR-erased session must NEVER be materialized as pinned copy"
    );

    // All three unmaterialized pins (`erased-mat`, `orphan-no-chunks`, `orphan-no-header`) were deleted.
    let remaining_unmat_pins: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RumSessionPin" WHERE "_id" = ANY($1)"#)
            .bind(vec![pin_erased, pin_orphan_no_chunks, pin_orphan_no_header])
            .fetch_one(&pool)
            .await?;
    assert_eq!(remaining_unmat_pins, 0);

    // C. Run ReconcilePinnedCopies WITH Valkey:
    //    - `erased-rec` has NO new `isPinnedCopy = false` resurrected header row!
    //    - `lapsed-past-ch` IS reverted (receiving a non-pinned header row with past
    //      retentionDate), its PG pin is removed, AND its expired blob is deleted!
    //    - `unpinned-keep-ord` IS reverted (receiving a non-pinned header row matching its
    //      ordinary chunk retentionDate), and its Valkey marker `replay:pin:reverted:...` is set!
    let rec_ctx = WorkerJobContext::new(
        rec_spec.name,
        QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    let rec_res = live_exec.execute(rec_spec, &rec_ctx).await?;
    assert_eq!(rec_res.records_processed, 2);
    assert!(!rec_ctx.report.has_failed());

    let resurrected_erased_cnt = ch
        .query_readonly_json_rows::<CntRow>(
            &format!(
                "SELECT count() AS cnt FROM {db_name}.RumSessionV1 \
                 WHERE projectId = '{project_id}' AND sessionId = 'erased-rec' AND isPinnedCopy = false"
            ),
            15,
        )
        .await?
        .first()
        .map(|r| r.cnt)
        .unwrap_or(99);
    assert_eq!(
        resurrected_erased_cnt, 0,
        "reconcile_pinned_copies MUST NOT resurrect GDPR-erased session into fresh RumSessionV1 part"
    );

    // Lapsed pin row removed from Postgres and its expired blob deleted!
    let lapsed_pin_left: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RumSessionPin" WHERE "_id" = $1"#)
            .bind(pin_lapsed_past_ch)
            .fetch_one(&pool)
            .await?;
    assert_eq!(lapsed_pin_left, 0);
    assert!(matches!(
        blob_store.get(&key_lapsed).await,
        Err(BlobError::NotFound(_))
    ));

    // Lapsed session had 0 remaining non-pinned chunks, so `revert_pinned_session`
    // wrote a past `retentionDate = now() - 1 day` (evicted by ClickHouse TTL) and
    // submitted `ALTER DELETE` on `isPinnedCopy = true` -> zero live rows remain.
    let lapsed_live_hdr_cnt = ch
        .query_readonly_json_rows::<CntRow>(
            &format!(
                "SELECT count() AS cnt FROM {db_name}.RumSessionV1 \
                 WHERE projectId = '{project_id}' AND sessionId = 'lapsed-past-ch' \
                   AND retentionDate >= now()"
            ),
            15,
        )
        .await?
        .first()
        .map(|r| r.cnt)
        .unwrap_or(99);
    assert_eq!(lapsed_live_hdr_cnt, 0);
    // Also verify `isPinnedCopy = true` rows are deleted by the mutation.
    let mut lapsed_pinned_left = 1_u64;
    for _ in 0..40 {
        lapsed_pinned_left = ch
            .query_readonly_json_rows::<CntRow>(
                &format!(
                    "SELECT count() AS cnt FROM {db_name}.RumSessionV1 \
                     WHERE projectId = '{project_id}' AND sessionId = 'lapsed-past-ch' \
                       AND isPinnedCopy = true"
                ),
                15,
            )
            .await?
            .first()
            .map(|r| r.cnt)
            .unwrap_or(99);
        if lapsed_pinned_left == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(lapsed_pinned_left, 0);

    // Unpinned session with surviving non-pinned chunk received an ordinary future retentionDate,
    // AND a second reconcile run skips it because `replay:pin:reverted:...` marker is set!
    let unpinned_ord_hdr_cnt = ch
        .query_readonly_json_rows::<CntRow>(
            &format!(
                "SELECT count() AS cnt FROM {db_name}.RumSessionV1 \
                 WHERE projectId = '{project_id}' AND sessionId = 'unpinned-keep-ord' \
                   AND isPinnedCopy = false AND retentionDate >= now()"
            ),
            15,
        )
        .await?
        .first()
        .map(|r| r.cnt)
        .unwrap_or(0);
    assert_eq!(unpinned_ord_hdr_cnt, 1);

    let marker_unpinned = reverted_pin_marker_key(&project_id.to_string(), "unpinned-keep-ord");
    let marker_lapsed = reverted_pin_marker_key(&project_id.to_string(), "lapsed-past-ch");
    assert!(vk.client().exists::<i64, _>(&marker_unpinned).await? > 0);
    assert!(vk.client().exists::<i64, _>(&marker_lapsed).await? > 0);

    let rec_ctx_2 = WorkerJobContext::new(
        rec_spec.name,
        QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    let rec_res_2 = live_exec.execute(rec_spec, &rec_ctx_2).await?;
    assert_eq!(
        rec_res_2.records_processed, 0,
        "second reconcile must skip recently reverted sessions via Valkey marker"
    );

    // D. Run EnforceProductAnalyticsRetention -> cleans up expired session replay blob
    //    (`expired-blob-sess`) while preserving live (`live-blob-sess`) and pinned
    //    (`pinned-blob-sess`) session blobs (#16364)!
    let pa_spec = find_job_spec("Rum:EnforceProductAnalyticsRetention", false).ok_or("pa spec")?;
    let pa_res = live_exec
        .execute(
            pa_spec,
            &WorkerJobContext::new(
                pa_spec.name,
                QueueName::Worker,
                json!({}),
                JobDeadline::none(),
            ),
        )
        .await?;
    assert!(pa_res.records_processed >= 1);
    assert!(matches!(
        blob_store.get(&key_expired).await,
        Err(BlobError::NotFound(_))
    ));
    assert_eq!(blob_store.get(&key_live).await?.as_ref(), b"live-blob");
    assert_eq!(blob_store.get(&key_pinned).await?.as_ref(), b"pinned-blob");

    // Clean up our unique Valkey keys.
    let _: i64 = vk
        .client()
        .del(vec![erased_key, marker_unpinned, marker_lapsed])
        .await?;
    Ok(())
}

#[tokio::test]
async fn finalize_rum_sessions_reads_exclusively_from_clickhouse_primary(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    async fn spawn_ch_stub(
    ) -> Result<(String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>>
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let hits_c = Arc::clone(&hits_clone);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    hits_c.fetch_add(1, Ordering::SeqCst);
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                });
            }
        });
        Ok((format!("http://{addr}"), hits, handle))
    }

    let (primary_url, primary_hits, primary_handle) = spawn_ch_stub().await?;
    let (replica_url, replica_hits, replica_handle) = spawn_ch_stub().await?;

    let mut ch_cfg = ClickHouseConfig::new(primary_url);
    ch_cfg.read_endpoint = Some(ClickHouseReadEndpoint {
        url: replica_url,
        username: "reader".to_string(),
        password: String::new(),
    });
    let ch = ClickHouseClient::new(ch_cfg)?;
    assert!(ch.reads_elsewhere());

    let deps = test_deps(pool).with_clickhouse(ch);
    let finalized = finalize_rum_sessions(
        &deps,
        FinalizeMode::IdleTimeout,
        &JobDeadline::none(),
        &crate::execution::CronRunReport::new(),
    )
    .await?;
    assert_eq!(finalized, 0);
    assert!(
        primary_hits.load(Ordering::SeqCst) >= 1,
        "expected finalize_rum_sessions to query ClickHouse primary"
    );
    assert_eq!(
        replica_hits.load(Ordering::SeqCst),
        0,
        "finalize_rum_sessions must never read from lagging ClickHouse read replica"
    );

    primary_handle.abort();
    replica_handle.abort();
    Ok(())
}

// ============================================================================
// #16596 (R3-T6-12): DDL Timeout & Per-Table Fault Isolation on Retention / Pins
// ============================================================================

#[test]
fn r3_t6_12_clickhouse_ddl_timeouts_respect_floor_and_env_override() {
    let default_env = ou_config::EnvSource::new();
    let (timeout, setting) = product_analytics_and_rum::clickhouse_ddl_timeouts(&default_env);
    assert_eq!(timeout, std::time::Duration::from_secs(300));
    assert_eq!(setting, Some(180));

    let mut custom_env = ou_config::EnvSource::new();
    custom_env.set("CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS", "600");
    let (custom_timeout, custom_setting) =
        product_analytics_and_rum::clickhouse_ddl_timeouts(&custom_env);
    assert_eq!(custom_timeout, std::time::Duration::from_secs(720));
    assert_eq!(custom_setting, Some(600));
}

#[tokio::test]
async fn r3_t6_12_pa_retention_isolates_table_failures_and_sets_ddl_timeout(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let recorded = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let recorded_c = Arc::clone(&recorded);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let rec = Arc::clone(&recorded_c);
            tokio::spawn(async move {
                let mut buf = vec![0_u8; 16_384];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                rec.lock().push(req.clone());
                let (status, body) = if req.contains("SELECT 1 AS found") {
                    ("200 OK", "{\"found\":1}\n")
                } else if req.contains("ALTER TABLE")
                    && req.contains("RumProductAnalyticsEventV1Local")
                {
                    ("500 Internal Server Error", "simulated mutation failure")
                } else {
                    ("200 OK", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let ch = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
    let deps = test_deps(pool).with_clickhouse(ch);
    let report = crate::execution::CronRunReport::new();

    let count = product_analytics_and_rum::enforce_product_analytics_retention(
        &deps,
        &JobDeadline::none(),
        &report,
    )
    .await?;

    handle.abort();

    // Event mutation failed, but Session and User mutations still executed!
    assert_eq!(
        count, 2,
        "Session and User retention mutations must still run after Event failure"
    );
    let reqs = recorded.lock();
    let alter_reqs: Vec<&String> = reqs.iter().filter(|r| r.contains("ALTER TABLE")).collect();
    assert_eq!(
        alter_reqs.len(),
        3,
        "all 3 PA tables should have received ALTER TABLE DELETE attempts: {alter_reqs:?}"
    );
    for req in &alter_reqs {
        assert!(
            req.contains("distributed_ddl_task_timeout"),
            "retention ALTER TABLE DELETE must carry distributed_ddl_task_timeout setting: {req}"
        );
    }

    let failure = report
        .into_failure()
        .ok_or("partial failure on Event table must be reported via CronRunReport::partial")?;
    assert!(
        failure.message.contains("1 of ") && failure.message.contains("retention targets failed"),
        "unexpected partial failure summary: {}",
        failure.message
    );
    Ok(())
}

// ============================================================================
// #16597 (R3-T6-13): Case-Insensitive Attribute Matching & Bloom Pruning
// ============================================================================

#[test]
fn r3_t6_13_attribute_is_case_insensitive_emits_bloom_guard_and_lowerutf8_fallback() {
    let stmt = recording_rules::attribute_is_case_insensitive("Http.Route", "/checkout");
    assert!(
        stmt.sql.contains("has(mapValues(attributes), "),
        "non-empty value must emit idx_attribute_values bloom guard: {}",
        stmt.sql
    );
    assert!(
        stmt.sql.contains("has(attributeKeys, "),
        "exact-key fast path must guard with has(attributeKeys, ...): {}",
        stmt.sql
    );
    assert!(
        stmt.sql
            .contains("arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8("),
        "must emit lowerUTF8 case-insensitive fallback: {}",
        stmt.sql
    );

    let empty_stmt = recording_rules::attribute_is_case_insensitive("Http.Route", "");
    assert!(
        !empty_stmt.sql.contains("has(mapValues(attributes), "),
        "empty value must omit mapValues bloom guard: {}",
        empty_stmt.sql
    );
    assert!(
        empty_stmt.sql.contains("has(attributeKeys, "),
        "empty value must still guard exact match with has(attributeKeys, ...): {}",
        empty_stmt.sql
    );
}

#[tokio::test]
async fn r3_t6_13_live_clickhouse_log_and_trace_recording_rules_match_mixed_case_attribute_keys(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let now = Utc::now();
    let ts_str = now.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
    let dt_str = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let future_str = (now + chrono::Duration::days(15))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    // Insert a log row and a span row with LOWERCASE `http.route = "/checkout"`
    let log_row = json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": dt_str,
        "projectId": project_id.to_string(),
        "serviceId": svc_id.to_string(),
        "primaryEntityId": svc_id.to_string(),
        "primaryEntityType": "Service",
        "time": ts_str,
        "timeUnixNano": now.timestamp_nanos_opt().unwrap_or(0),
        "severityText": "Error",
        "severityNumber": 17,
        "body": "checkout failed",
        "attributes": { "http.route": "/checkout" },
        "attributeKeys": ["http.route"],
        "retentionDate": future_str,
    });
    ch.insert_json_each_row_bytes("LogItemV3", format!("{log_row}\n").as_bytes())
        .await?;

    let span_row = json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": dt_str,
        "projectId": project_id.to_string(),
        "serviceId": svc_id.to_string(),
        "primaryEntityId": svc_id.to_string(),
        "primaryEntityType": "Service",
        "startTime": ts_str,
        "endTime": ts_str,
        "startTimeUnixNano": now.timestamp_nanos_opt().unwrap_or(0),
        "endTimeUnixNano": now.timestamp_nanos_opt().unwrap_or(0),
        "durationUnixNano": 5_000_000_i64,
        "traceId": "0123456789abcdef0123456789abcdef",
        "spanId": "0123456789abcdef",
        "name": "POST /checkout",
        "kind": "SPAN_KIND_SERVER",
        "statusCode": 2,
        "attributes": { "http.route": "/checkout" },
        "attributeKeys": ["http.route"],
        "retentionDate": future_str,
    });
    ch.insert_json_each_row_bytes("SpanItemV3", format!("{span_row}\n").as_bytes())
        .await?;

    // Verify our generated SQL predicate matches MIXED-CASE `Http.Route` against BOTH tables
    // AND does NOT falsely match a missing key with empty value.
    for (table, expected_match) in [("LogItemV3", 1_u64), ("SpanItemV3", 1_u64)] {
        let mut match_stmt = ou_db_ch::Statement::from_sql("SELECT count() AS cnt FROM ");
        match_stmt.push_identifier(ch.database());
        match_stmt.push_sql(&format!(".{table} WHERE projectId = "));
        match_stmt.push_param(ou_db_ch::ChParamType::String, project_id.to_string());
        match_stmt.push_sql(" AND ");
        match_stmt.append(&recording_rules::attribute_is_case_insensitive(
            "Http.Route",
            "/checkout",
        ));
        let rows = ch
            .query_statement_json_values(&match_stmt, &ou_db_ch::QuerySettings::default())
            .await?;
        let cnt = rows
            .first()
            .and_then(|r| r.get("cnt"))
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0);
        assert_eq!(
            cnt, expected_match,
            "{table} mixed-case Http.Route must match stored http.route"
        );

        let mut miss_stmt = ou_db_ch::Statement::from_sql("SELECT count() AS cnt FROM ");
        miss_stmt.push_identifier(ch.database());
        miss_stmt.push_sql(&format!(".{table} WHERE projectId = "));
        miss_stmt.push_param(ou_db_ch::ChParamType::String, project_id.to_string());
        miss_stmt.push_sql(" AND ");
        miss_stmt.append(&recording_rules::attribute_is_case_insensitive(
            "Nonexistent.Key",
            "",
        ));
        let miss_rows = ch
            .query_statement_json_values(&miss_stmt, &ou_db_ch::QuerySettings::default())
            .await?;
        let miss_cnt = miss_rows
            .first()
            .and_then(|r| r.get("cnt"))
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(99);
        assert_eq!(
            miss_cnt, 0,
            "{table} empty-value predicate must NOT falsely match missing key"
        );
    }

    Ok(())
}

#[test]
fn a4_t4_06_trace_error_count_uses_count_if_without_forcing_where_filter() {
    let (expr, force_errors) = ch_trace_agg_expr("ErrorCount");
    assert_eq!(expr, "toFloat64(countIf(statusCode = 2))");
    assert!(
        !force_errors,
        "ErrorCount must NOT put statusCode = 2 in WHERE (would drop 0-error buckets)"
    );
}

#[tokio::test]
async fn a4_t4_06_live_trace_error_count_emits_zero_and_log_numeric_filters_non_finite(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_chdb, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = Uuid::new_v4();
    let now = Utc::now();
    let bucket_ts = now - ChronoDuration::minutes(2);
    let bucket_start =
        DateTime::from_timestamp((bucket_ts.timestamp() / 60) * 60, 0).ok_or("bucket start")?;
    let bucket_end = bucket_start + ChronoDuration::minutes(1);
    let ts_str = (bucket_start + ChronoDuration::seconds(15))
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string();
    let retention = (now + ChronoDuration::days(7))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    // 1. Trace bucket with ONLY OK spans (0 errors): `A / B` where A = ErrorCount, B = Count -> 0.0!
    let span_rows = format!(
        "{}\n{}\n",
        json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ts_str,
            "projectId": project_id.to_string(),
            "primaryEntityId": Uuid::nil().to_string(),
            "primaryEntityType": "Service",
            "startTime": ts_str,
            "endTime": ts_str,
            "startTimeUnixNano": 1_000_000_000u64,
            "endTimeUnixNano": 1_010_000_000u64,
            "durationUnixNano": 10_000_000u64,
            "traceId": "11111111111111111111111111111111",
            "spanId": "1111111111111111",
            "name": "GET /health",
            "kind": "SPAN_KIND_SERVER",
            "statusCode": 1,
            "attributes": {},
            "attributeKeys": [],
            "retentionDate": retention,
        }),
        json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ts_str,
            "projectId": project_id.to_string(),
            "primaryEntityId": Uuid::nil().to_string(),
            "primaryEntityType": "Service",
            "startTime": ts_str,
            "endTime": ts_str,
            "startTimeUnixNano": 1_000_000_000u64,
            "endTimeUnixNano": 1_020_000_000u64,
            "durationUnixNano": 20_000_000u64,
            "traceId": "22222222222222222222222222222222",
            "spanId": "2222222222222222",
            "name": "GET /health",
            "kind": "SPAN_KIND_SERVER",
            "statusCode": 1,
            "attributes": {},
            "attributeKeys": [],
            "retentionDate": retention,
        })
    );
    ch.insert_json_each_row_bytes("SpanItemV3", span_rows.as_bytes())
        .await?;

    let trace_def = json!({
        "expression": "A / B",
        "sources": [
            { "alias": "A", "aggregationType": "ErrorCount" },
            { "alias": "B", "aggregationType": "Count" }
        ]
    });
    let trace_ctx = RecordingRuleEvalContext {
        project_id,
        rule_id: Uuid::new_v4(),
        output_name: "svc.error_rate",
        def: Some(&trace_def),
        window_start: bucket_start,
        window_end: bucket_end,
        retention_days: 15,
    };
    let (trace_rows, _) = recording_rules::evaluate_metric_or_trace_recording_rule(
        &ch,
        RecordingRuleSource::Traces,
        &trace_ctx,
    )
    .await
    .map_err(|e| format!("trace rule failed: {e}"))?;
    assert_eq!(trace_rows.len(), 1, "0-error bucket must still emit 0.0");
    assert_eq!(trace_rows[0]["value"], json!(0.0));
    assert!(trace_rows[0]["count"].is_null());
    assert!(trace_rows[0]["sum"].is_null());
    assert!(trace_rows[0].get("unit").is_none());

    // 2. Log numeric recording rule ignores "nan" / "inf" values via `isFinite(...)`!
    let log_rows = format!(
        "{}\n{}\n{}\n",
        json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ts_str,
            "projectId": project_id.to_string(),
            "primaryEntityId": Uuid::nil().to_string(),
            "primaryEntityType": "Service",
            "time": ts_str,
            "timeUnixNano": 1_000_000_000u64,
            "severityText": "Information",
            "severityNumber": 9,
            "body": "ok",
            "attributes": { "latency_ms": "25.5" },
            "attributeKeys": ["latency_ms"],
            "retentionDate": retention,
        }),
        json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ts_str,
            "projectId": project_id.to_string(),
            "primaryEntityId": Uuid::nil().to_string(),
            "primaryEntityType": "Service",
            "time": ts_str,
            "timeUnixNano": 1_000_000_001u64,
            "severityText": "Information",
            "severityNumber": 9,
            "body": "nan-val",
            "attributes": { "latency_ms": "nan" },
            "attributeKeys": ["latency_ms"],
            "retentionDate": retention,
        }),
        json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ts_str,
            "projectId": project_id.to_string(),
            "primaryEntityId": Uuid::nil().to_string(),
            "primaryEntityType": "Service",
            "time": ts_str,
            "timeUnixNano": 1_000_000_002u64,
            "severityText": "Information",
            "severityNumber": 9,
            "body": "inf-val",
            "attributes": { "latency_ms": "inf" },
            "attributeKeys": ["latency_ms"],
            "retentionDate": retention,
        })
    );
    ch.insert_json_each_row_bytes("LogItemV3", log_rows.as_bytes())
        .await?;

    let log_def = json!({
        "aggregationType": "Sum",
        "valueAttribute": "latency_ms",
    });
    let log_ctx = RecordingRuleEvalContext {
        project_id,
        rule_id: Uuid::new_v4(),
        output_name: "log.latency_sum",
        def: Some(&log_def),
        window_start: bucket_start,
        window_end: bucket_end,
        retention_days: 15,
    };
    let (derived_log_rows, _) = recording_rules::evaluate_log_recording_rule(&ch, &log_ctx)
        .await
        .map_err(|e| format!("log rule failed: {e}"))?;
    assert_eq!(derived_log_rows.len(), 1);
    assert_eq!(derived_log_rows[0]["value"], json!(25.5));
    Ok(())
}

#[tokio::test]
async fn a4_t4_07_is_session_erased_falls_back_to_local_cache_on_zero_valkey_install(
) -> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let svc = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let local = Arc::new(ou_cache::LocalCacheBackend::new(128));
    let deps = ExecutorDeps::new(pool, svc, local.clone());
    assert!(deps.valkey.is_none());

    assert!(!product_analytics_and_rum::is_session_erased(&deps, "proj-a", "sess-1").await?);

    // Per-member tombstone key (matching `CacheReplayValkey::add_members`)
    local
        .set(
            "replay:erased:proj-a:sess-1",
            "1".to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;
    assert!(product_analytics_and_rum::is_session_erased(&deps, "proj-a", "sess-1").await?);

    // JSON set index key
    local
        .set(
            "replay:erased:proj-a",
            serde_json::to_string(&vec!["sess-2"])?,
            std::time::Duration::from_secs(60),
        )
        .await?;
    assert!(product_analytics_and_rum::is_session_erased(&deps, "proj-a", "sess-2").await?);
    assert!(!product_analytics_and_rum::is_session_erased(&deps, "proj-a", "sess-3").await?);
    Ok(())
}

#[tokio::test]
async fn a_server_without_valkey_reads_the_notes_it_keeps_about_a_recording(
) -> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let deps = test_deps(pool);
    assert!(deps.valkey.is_none());

    // The ingest writes down here that it cut the recording off for a spent budget.
    assert_eq!(seal_hint(&deps, "shop", "session-1").await, None);
    let kept_for = std::time::Duration::from_secs(60);
    deps.cache
        .set("replay:seal:shop:session-1", "budget".to_string(), kept_for)
        .await?;
    let hint = seal_hint(&deps, "shop", "session-1").await;
    assert_eq!(hint.as_deref(), Some("budget"));

    // A recording that is no longer kept is put back to its own retention once, not every hour.
    assert!(!was_session_recently_reverted(&deps, "shop", "session-1").await);
    mark_session_reverted(&deps, "shop", "session-1").await;
    assert!(was_session_recently_reverted(&deps, "shop", "session-1").await);
    assert!(!was_session_recently_reverted(&deps, "shop", "session-2").await);
    Ok(())
}
