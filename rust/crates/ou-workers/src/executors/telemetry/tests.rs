use super::product_analytics_and_rum::*;
use super::recording_rules::*;
use super::*;
use crate::catalog::{find_job_spec, DomainJobExecutor};
use crate::cron::WorkerJobContext;
use crate::execution::JobDeadline;
use crate::queues::QueueName;
use crate::test_helpers::{capture_mail_service, seed_row, test_deps, unreachable_ch_client};
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use fred::interfaces::KeysInterface;
use ou_cache::ValkeyCacheBackend;
use ou_config::EnvSource;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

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
    assert_eq!(row["unit"], "%");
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
    assert!(is_safe_attr_key("http.method"));
    assert!(!is_safe_attr_key("bad;drop"));
    assert_eq!(ch_metric_agg_expr("Avg"), "toFloat64(avg(value))");
    assert_eq!(ch_metric_agg_expr("Count"), "toFloat64(count())");
    assert_eq!(ch_metric_agg_expr("Min"), "toFloat64(min(value))");
    assert_eq!(ch_metric_agg_expr("Max"), "toFloat64(max(value))");
    assert_eq!(ch_metric_agg_expr("other"), "toFloat64(sum(value))");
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
        fetch_project_metric_retention_days(&pool, project_id).await,
        10
    );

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
            &JobDeadline::none()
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

    for (sid, start_s) in [
        (ended_sid, &ended_start),
        (idle_sid, &idle_start),
        (orphan_sid, &orphan_start),
        (erased_sid, &idle_start),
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
                    "version": 1,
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
                "sessionId": ended_sid, "tabId": "tab-1", "chunkIndex": 0, "version": 1,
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
                "sessionId": ended_sid, "tabId": "tab-1", "chunkIndex": 2, "version": 1,
                "chunkStartOffsetMs": 4000, "chunkEndOffsetMs": 9000, "eventCount": 8,
                "hasFullSnapshot": false, "isFinal": true, "payloadBytes": 256,
                "url": "https://app.example/cart", "routes": ["/cart"],
                "retentionDate": future_ret,
            }),
            json!({
                "_id": Uuid::new_v4().to_string(), "createdAt": chunk_created,
                "projectId": project_id.to_string(), "rumApplicationId": app_3m.to_string(),
                "primaryEntityId": app_3m.to_string(), "primaryEntityType": "RumApplication",
                "sessionId": idle_sid, "tabId": "tab-1", "chunkIndex": 0, "version": 1,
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
        assert!(rec2.records_processed >= 2);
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
            project_id,
            Uuid::new_v4(),
            "derived.log.agg",
            Some(&def),
            w_start,
            w_end,
            15,
        )
        .await;
    }
    let expired_dl = JobDeadline::none();
    expired_dl.end(crate::execution::DeadlineReason::Timeout("expired".into()));
    assert_eq!(
        compute_recording_rules(&deps, RecordingRuleSource::Logs, &expired_dl).await?,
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
    let ok_flag = compute_single_recording_rule(
        &deps_bad_ch,
        RecordingRuleSource::Logs,
        "LogRecordingRule",
        bad_ch_rule,
        project_id,
        "derived.bad.ch",
        None,
        Some(&json!({ "aggregationType": "Count" })),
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
