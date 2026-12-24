//! Live PostgreSQL + ClickHouse + mock-AWS-WAF integration tests covering:
//! - `evidence/blocks.rs` (CIDR/Challenge/Cloudflare sampled/un-enforced/AWS WAF sampled/indicator blocks)
//! - `evidence/case_facts.rs` (monitors down, own-project record matching, Prefix route attacks, ChangeEventV1 deploys & 90d lookback & code hosts)
//! - `types/evidence.rs` (`read_route_fix_state_from_pg`)
//! - `evidence/mod.rs` (`LiveStepCheckEvidence` memoization + missing ClickHouse error + `Debug`)
//! - `runner.rs` (lease contention, non-due skip, `with_checks`, `SecurityCaseStepCheckExecutor` builders & unknown job error)

use super::{
    build_service, insert_ch_rows, seed_project_with_statuses, seed_security_case, status_json,
    CaseSeed, RecordingRealtime, ScriptedTransport, CH_TABLES, TEST_SECRET,
};
use crate::common::TestResult;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_code_host::pull_request_state::PullRequestState;
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::RealtimeEventEmitter;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::security_case_connections::match_rules::SECURITY_LOG_RESOURCE_ID_ATTRIBUTE;
use ou_domain_platform::security_case_step_checks::evidence::blocks::{
    get_aws_waf_console_url, read_address_blocks, read_indicator_blocks,
};
use ou_domain_platform::security_case_step_checks::evidence::case_facts::{
    read_address_facts, read_fix_changes, read_monitors_down, read_route_attacks,
};
use ou_domain_platform::security_case_step_checks::evidence::{
    LiveEvidenceDeps, LiveStepCheckEvidence,
};
use ou_domain_platform::security_case_step_checks::helpers::{
    RouteAttackScope, RouteMatch, RouteMatchKind,
};
use ou_domain_platform::security_case_step_checks::response_plan::{
    ResponsePlan, RESPONSE_STEP_KINDS,
};
use ou_domain_platform::security_case_step_checks::types::{
    plain_sentence, read_route_fix_state_from_pg, route_fix_step_key, words, ResponseLink,
    SecurityCaseStepCheckEvidence, SecurityCaseStepCheckState, StepCheck, StepCheckCase,
    StepCheckContext, StepCheckEvidence, StepCheckResult,
};
use ou_domain_platform::security_case_step_checks::{
    SecurityCaseStepCheckExecutor, SecurityCaseStepCheckRunner, CHECK_RESPONSE_STEPS_NOW_JOB,
};
use ou_domain_platform::security_cloud_waf::types::{AwsWafArn, AwsWafScope};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use ou_security_connectors::ConnectorTransport;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

async fn handle_wafv2_sampled(body: Bytes) -> (StatusCode, String) {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let metric = parsed
        .get("RuleMetricName")
        .and_then(Value::as_str)
        .unwrap_or("");
    let action = if metric.to_ascii_lowercase().contains("challenge") {
        "CHALLENGE"
    } else {
        "BLOCK"
    };
    let ts = Utc::now().timestamp() as f64 - 60.0;
    (
        StatusCode::OK,
        json!({
            "SampledRequests": [
                {
                    "Action": action,
                    "Timestamp": ts,
                    "Request": {
                        "ClientIP": "198.51.100.25",
                        "Headers": []
                    }
                }
            ]
        })
        .to_string(),
    )
}

#[tokio::test]
async fn blocks_reader_covers_cidr_challenge_cloudflare_sampled_aws_waf_and_indicator_blocks(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(CH_TABLES).await?);
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let now = Utc::now();
    let ip = "198.51.100.25";

    // Console URL helper (Regional & CloudFront)
    let reg_arn = AwsWafArn {
        arn: "arn:aws:wafv2:us-west-2:111122223333:regional/webacl/Prod%20ACL/acl-1".to_string(),
        partition: "aws".to_string(),
        account_id: "111122223333".to_string(),
        region: "us-west-2".to_string(),
        scope: AwsWafScope::Regional,
        resource_type: "webacl".to_string(),
        name: "Prod ACL".to_string(),
        id: "acl-1".to_string(),
    };
    assert!(get_aws_waf_console_url(&reg_arn).contains("region=us-west-2"));
    let cf_arn = AwsWafArn {
        scope: AwsWafScope::CloudFront,
        ..reg_arn
    };
    assert!(get_aws_waf_console_url(&cf_arn).contains("region=global"));

    // Invalid address -> empty
    assert!(read_address_blocks(
        &pool,
        Some(&ch),
        None,
        None,
        None,
        seeded.project_id,
        "not-an-ip",
        now
    )
    .await
    .map_err(|e| e.to_string())?
    .is_empty());

    // 1. CIDR Range Block (Applied + fresh confirmed)
    let range_block_id = Uuid::new_v4();
    let applied_at = now - Duration::minutes(20);
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "reach", "source", "reason", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IpRange', '198.51.100.0/24', 'Block', 'Active', 'Edge', 'Person', 'range', 'System', $3, $3)"#,
    )
    .bind(range_block_id)
    .bind(seeded.project_id)
    .bind(applied_at)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "appliedAt", "lastConfirmedAt", "providerRef",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Cloudflare', 'cf:z1', 'CF Zone', 'Applied', $4, $5, 'cf-r1', $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(range_block_id)
    .bind(applied_at)
    .bind(now - Duration::minutes(1))
    .execute(&pool)
    .await?;

    // 2. Exact IP Challenge (Applied + fresh confirmed) + Cloudflare sampled challenge event (sample_interval = 10 -> ABOUT)
    let chal_block_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "reach", "source", "reason", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IpAddress', $3, 'Challenge', 'Active', 'Edge', 'Person', 'chal', 'System', $4, $4)"#,
    )
    .bind(chal_block_id)
    .bind(seeded.project_id)
    .bind(ip)
    .bind(applied_at)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "appliedAt", "lastConfirmedAt", "providerRef",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Cloudflare', 'cf:z2', 'CF Chal', 'Applied', $4, $5, 'cf-chal-1', $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(chal_block_id)
    .bind(applied_at)
    .bind(now - Duration::minutes(1))
    .execute(&pool)
    .await?;

    // 3. Un-enforced Pending block + Expired block (ignored)
    let pending_block_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "reach", "source", "reason", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IpRange', '198.51.100.24/30', 'Challenge', 'Active', 'Edge', 'Person', 'pend', 'System', $3, $3)"#,
    )
    .bind(pending_block_id)
    .bind(seeded.project_id)
    .bind(applied_at)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $2, $3, 'Cloudflare', 'cf:z3', 'CF Pend', 'Pending', $4, $4),
           ($5, 1, $2, $3, 'CrowdStrike', 'cs:1', 'CS Machine', 'Applied', $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(pending_block_id)
    .bind(applied_at)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "expiresAt", "reach", "source", "reason", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IpRange', '198.51.100.0/25', 'Block', 'Active', $3, 'Edge', 'Person', 'expired', 'System', $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(now - Duration::minutes(5))
    .bind(applied_at)
    .execute(&pool)
    .await?;

    insert_ch_rows(
        &ch,
        "SecurityEventItemV1",
        &[json!({
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "time": format_clickhouse_datetime64(now - Duration::minutes(5)),
            "eventUid": "cf-chal-sampled-1",
            "className": "HTTP Activity",
            "vendorName": "Cloudflare",
            "productName": "Cloudflare WAF",
            "principalIp": ip,
            "attributes": {
                "oneuptime.edge.action": "challenged",
                "oneuptime.edge.sample_interval": "10",
                "cloudflare.rule.id": "cf-chal-1"
            },
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now - Duration::minutes(5)),
        })],
    )
    .await?;

    // 4. AWS CloudConnection + SecurityBlockCloudWaf for AWS WAF GetSampledRequests
    let aws_conn_id = Uuid::new_v4();
    let enc_aws = encrypt(
        &json!({ "accessKeyId": "AKIAWAF123", "secretAccessKey": "waf-secret" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" (
               "_id", "version", "projectId", "name", "provider", "config", "secrets",
               "isEnabled", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'AWS WAF', 'aws', $3, $4, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(aws_conn_id)
    .bind(seeded.project_id)
    .bind(json!({
        "authMethod": "aws-access-key",
        "regions": "us-east-1",
        "wafBlocklist": "rule"
    }))
    .bind(enc_aws)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityBlockCloudWaf" (
               "_id", "version", "projectId", "cloudConnectionId", "cloudProvider",
               "wafId", "name", "region", "clientAddress", "status", "ruleDetails",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, 'aws',
               'arn:aws:wafv2:us-east-1:111122223333:regional/webacl/edge-acl/11111111-2222-3333-4444-555555555555',
               'Edge ACL', 'us-east-1', 'Direct', 'Enforcing',
               '{"sampledMetricNames":{"Block":"custom-block-metric"}}'::jsonb,
               'System', NOW(), NOW()
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(aws_conn_id)
    .execute(&pool)
    .await?;

    let waf_router = Router::new().route("/aws/wafv2/{region}/", post(handle_wafv2_sampled));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, waf_router).await;
    });
    let clouds = Arc::new(
        Clouds::local(
            &format!("http://{addr}"),
            AwsKeys {
                access_key_id: "AKIAWAF123".to_string(),
                secret_access_key: "waf-secret".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| format!("clouds: {e}"))?,
    );

    let evidence = read_address_blocks(
        &pool,
        Some(&ch),
        Some(&clouds),
        Some(TEST_SECRET),
        None,
        seeded.project_id,
        ip,
        now,
    )
    .await
    .map_err(|e| e.to_string())?;
    srv.abort();

    assert!(evidence
        .iter()
        .any(|e| e.sentence.template == words::CHECK_BLOCK_RANGE_ENFORCED_AT.into()));
    assert!(evidence.iter().any(|e| {
        e.sentence.template == words::CHECK_BLOCK_CHALLENGED_AT.into()
            && e.facts
                .iter()
                .any(|f| f.template == words::CHECK_BLOCK_CLOUDFLARE_CHALLENGED_ABOUT.into())
    }));
    assert!(evidence.iter().any(|e| e.is_not_enforced && e.is_applying));
    assert!(evidence
        .iter()
        .any(|e| e.sentence.template == words::CHECK_BLOCK_AWS_WAF_SAMPLED.into()));
    assert!(evidence
        .iter()
        .any(|e| e.sentence.template == words::CHECK_CHALLENGE_AWS_WAF_SAMPLED.into()));

    // 5. Indicator blocks: active (holding + not_holding + Removed skipped) & ended (liftedAt / expiresAt)
    let ind_active = Uuid::new_v4();
    let ind_lifted = Uuid::new_v4();
    let lifted_at = now - Duration::minutes(15);
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "reach", "source", "reason", "liftedAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $2, 'Domain', 'evil.example', 'Block', 'Active', 'Everywhere', 'Person', 'bad', NULL, 'System', $3, $3),
           ($4, 1, $2, 'Domain', 'evil.example', 'Block', 'Lifted', 'Everywhere', 'Person', 'old', $5, 'System', $3, $3)"#,
    )
    .bind(ind_active)
    .bind(seeded.project_id)
    .bind(applied_at)
    .bind(ind_lifted)
    .bind(lifted_at)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "appliedAt", "lastConfirmedAt", "error",
               "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $2, $3, 'CrowdStrike', 'cs:1', 'CS Prod', 'Applied', $4, $5, NULL, $4, $4),
           ($6, 1, $2, $3, 'MicrosoftDefender', 'def:1', 'Defender', 'Failed', NULL, NULL, 'rate limited', $4, $4),
           ($7, 1, $2, $3, 'Cloudflare', 'cf:rem', 'CF Old', 'Removed', NULL, NULL, NULL, $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(ind_active)
    .bind(applied_at)
    .bind(now - Duration::minutes(1))
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let ind_reading = read_indicator_blocks(&pool, seeded.project_id, "EVIL.EXAMPLE", now)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ind_reading.blocks.len(), 1);
    assert_eq!(ind_reading.blocks[0].holding.len(), 1);
    assert_eq!(ind_reading.blocks[0].not_holding.len(), 1);
    assert_eq!(
        ind_reading.blocks[0].not_holding[0].reason.as_deref(),
        Some("rate limited")
    );
    assert!(ind_reading.last_ended_at.is_some());
    Ok(())
}

/// The blocks that hold an address are found among hundreds of blocked ranges (#17565): its own,
/// the last range, one of IPv6 - and none for an address no block holds.
#[tokio::test]
async fn an_address_s_blocks_are_found_among_hundreds_of_ranges() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = seed_project_with_statuses(&pool, false).await?.project_id;
    let now = Utc::now();
    let mut values: Vec<String> = (0..600)
        .map(|number| format!("10.{}.{}.0/24", number / 256, number % 256))
        .collect();
    values.push("2001:db8::/32".to_string());
    values.push("203.0.113.9".to_string());
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value",
               "action", "state", "reach", "source", "reason", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1,
                  CASE WHEN b."value" LIKE '%/%' THEN 'IpRange' ELSE 'IpAddress' END, b."value",
                  'Block', 'Active', 'Edge', 'Person', 'Known bad', $3, $3
           FROM UNNEST($2::text[]) AS b("value")"#,
    )
    .bind(project)
    .bind(&values)
    .bind(now - Duration::minutes(20))
    .execute(&pool)
    .await?;

    for (address, held_by) in [
        ("203.0.113.9", vec!["203.0.113.9"]),
        ("10.2.87.5", vec!["10.2.87.0/24"]),
        ("2001:DB8:0:1::7", vec!["2001:db8::/32"]),
        ("203.0.113.10", vec![]),
    ] {
        let evidence = read_address_blocks(&pool, None, None, None, None, project, address, now)
            .await
            .map_err(|e| e.to_string())?;
        let blocks: Vec<&str> = evidence
            .iter()
            .filter_map(|block| match &block.link {
                Some(ResponseLink::OpenBlocklist { value }) => Some(value.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(blocks, held_by, "{address}");
    }
    Ok(())
}

#[tokio::test]
async fn case_facts_monitors_prefix_routes_deploys_and_route_fix_state_from_pg() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(CH_TABLES).await?);
    let service = build_service(&pool).await?;
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let now = Utc::now();
    let opened_at = now - Duration::minutes(60);

    // 1. Monitors down: empty/invalid IDs -> empty; operational + down monitor -> reports down
    assert!(
        read_monitors_down(&pool, seeded.project_id, &[], opened_at, now)
            .await
            .map_err(|e| e.to_string())?
            .monitors
            .is_empty()
    );
    assert!(read_monitors_down(
        &pool,
        seeded.project_id,
        &["not-uuid".to_string()],
        opened_at,
        now
    )
    .await
    .map_err(|e| e.to_string())?
    .monitors
    .is_empty());

    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Checkout', 'checkout', NOW(), NOW())"#,
    )
    .bind(svc_id)
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;

    let status_up = Uuid::new_v4();
    let status_down = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "isOperationalState",
               "isOfflineState", "priority", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, 'Up', 'up', '#10b981', TRUE, FALSE, 1, NOW(), NOW()),
           ($2, 1, $3, 'Down', 'down', '#ef4444', FALSE, TRUE, 2, NOW(), NOW())"#,
    )
    .bind(status_up)
    .bind(status_down)
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;

    let mon_down = Uuid::new_v4();
    let mon_up = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, 'Checkout Health', 'checkout-health', 'Website', $4, NOW(), NOW()),
           ($2, 1, $3, 'Checkout Ping', 'checkout-ping', 'Ping', $5, NOW(), NOW())"#,
    )
    .bind(mon_down)
    .bind(mon_up)
    .bind(seeded.project_id)
    .bind(status_down)
    .bind(status_up)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ($1, $3), ($2, $3)"#,
    )
    .bind(mon_down)
    .bind(mon_up)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" (
               "_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt",
               "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, $4, $6, $8, NULL, NOW(), NOW()),
           ($2, 1, $3, $5, $7, $8, NULL, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(mon_down)
    .bind(mon_up)
    .bind(status_down)
    .bind(status_up)
    .bind(opened_at + Duration::minutes(10))
    .execute(&pool)
    .await?;

    let mon_reading = read_monitors_down(
        &pool,
        seeded.project_id,
        &[svc_id.to_string()],
        opened_at,
        now,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(mon_reading.monitors.len(), 2);
    assert_eq!(mon_reading.down.len(), 1);
    assert_eq!(mon_reading.down[0].name, "Checkout Health");

    // 2. Prefix route attacks + edgeStoppedAfter > 0
    insert_ch_rows(
        &ch,
        "SecurityEventItemV1",
        &[
            json!({
                "projectId": seeded.project_id.to_string(),
                "primaryEntityId": svc_id.to_string(),
                "time": format_clickhouse_datetime64(now - Duration::minutes(10)),
                "eventUid": "edge-stop-prefix-1",
                "classUid": 4002,
                "className": "HTTP Activity",
                "targetResource": "https://shop.example/api/v2/items/42?q=1",
                "attributes": {
                    "web.attack.kind": "xss",
                    "oneuptime.edge.action": "blocked"
                },
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(now - Duration::minutes(10)),
            }),
            json!({
                "projectId": seeded.project_id.to_string(),
                "primaryEntityId": svc_id.to_string(),
                "time": format_clickhouse_datetime64(now - Duration::minutes(5)),
                "eventUid": "app-prefix-1",
                "classUid": 4002,
                "className": "HTTP Activity",
                "requestOutcome": SecurityEventRequestOutcome::ReachedApp.as_str(),
                "attributes": {
                    "url.original": "/api/v2/items/99",
                    "web.attack.kind": "xss",
                    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE: svc_id.to_string()
                },
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(now - Duration::minutes(5)),
            }),
        ],
    )
    .await?;

    let prefix_scope = RouteAttackScope {
        route: "/api/v2/".to_string(),
        rule: RouteMatch {
            kind: RouteMatchKind::Prefix,
            path: "/api/v2/".to_string(),
        },
        kinds: vec!["xss".to_string()],
        service_ids: vec![svc_id.to_string()],
    };
    let ra = read_route_attacks(
        &ch,
        seeded.project_id,
        &prefix_scope,
        opened_at,
        now,
        Some(now - Duration::minutes(20)),
        Some(now - Duration::minutes(15)),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(ra.edge_stopped_after, 1);
    assert_eq!(ra.after.reached_app, 1);

    // 3. Fix changes: ChangeEventV1 deploys (kept + filtered ai/runbook/failed/cancelled + 90-day lookback)
    //    and every code host name (GitLab, Forgejo, Bitbucket, AzureDevOps, Git)
    let case_id = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 90,
            grouping_key: "fix-changes-case",
            entities: json!([]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: None,
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    for (idx, host) in ["GitLab", "Forgejo", "Bitbucket", "AzureDevOps", "Git"]
        .iter()
        .enumerate()
    {
        let repo_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CodeRepository" (
                   "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
                   "organizationName", "repositoryName", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, 'org', $3, NOW(), NOW())"#,
        )
        .bind(repo_id)
        .bind(seeded.project_id)
        .bind(format!("repo-{idx}"))
        .bind(format!("repo-{idx}-{}", repo_id.simple()))
        .bind(*host)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "SecurityCasePullRequest" (
                   "_id", "version", "projectId", "securityCaseId", "codeRepositoryId",
                   "pullRequestUrl", "pullRequestNumber", "pullRequestState",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(seeded.project_id)
        .bind(case_id)
        .bind(repo_id)
        .bind(if idx == 0 {
            "http://insecure.example/pr/1"
        } else {
            "https://example.com/pr/2"
        })
        .bind((idx + 1) as i32)
        .bind(PullRequestState::Open.as_str())
        .execute(&pool)
        .await?;
    }

    let change_ev = |at: chrono::DateTime<Utc>, etype: &str, attrs: Value| {
        json!({
            "_id": Uuid::now_v7().to_string(),
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "Service",
            "time": format_clickhouse_datetime64(at),
            "eventType": etype,
            "summary": "deploy",
            "attributes": attrs,
            "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
            "createdAt": format_clickhouse_datetime(at),
        })
    };
    insert_ch_rows(
        &ch,
        "ChangeEventV1",
        &[
            // Historical deploy 5 days ago -> triggers 90-day lookback when since == now - 1m
            change_ev(
                now - Duration::days(5),
                "deployment",
                json!({ "service.version": "v0.9.0" }),
            ),
            // Valid deployment after opened_at
            change_ev(
                now - Duration::minutes(15),
                "deployment",
                json!({ "git.commit.sha": "abcdef1234567890" }),
            ),
            // Ignored: oneuptime-ai source, failed status, cancelled status
            change_ev(
                now - Duration::minutes(12),
                "deployment",
                json!({ "oneuptime.change.source": "oneuptime-ai", "service.version": "v-ai" }),
            ),
            change_ev(
                now - Duration::minutes(11),
                "deployment",
                json!({ "oneuptime.change.status": "failed", "service.version": "v-fail" }),
            ),
            change_ev(
                now - Duration::minutes(10),
                "rollback",
                json!({ "oneuptime.change.status": "cancelled", "service.version": "v-cancel" }),
            ),
        ],
    )
    .await?;

    let fx = read_fix_changes(
        &pool,
        &ch,
        seeded.project_id,
        case_id,
        &[svc_id.to_string()],
        opened_at,
        now,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(fx.pull_requests.len(), 5);
    assert!(fx.pull_requests[0].url.is_empty()); // http:// rejected
    assert!(fx.pull_requests.iter().any(|p| p.host == "GitLab"));
    assert!(fx.pull_requests.iter().any(|p| p.host == "Azure DevOps"));
    assert_eq!(fx.deploys.len(), 1);
    assert_eq!(fx.deploys[0].label, "abcdef1");
    assert!(fx.has_deploy_data);

    // 90-day lookback when 0 deploys occurred after `now - 1m`
    let fx_lookback = read_fix_changes(
        &pool,
        &ch,
        seeded.project_id,
        case_id,
        &[svc_id.to_string()],
        now - Duration::minutes(1),
        now,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(fx_lookback.deploys.is_empty());
    assert!(fx_lookback.has_deploy_data);

    // Empty address for read_address_facts -> 0 TI feeds
    let empty_facts = read_address_facts(&pool, &service, &ch, seeded.project_id, "", now)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(empty_facts.threat_intel_feeds, 0);

    // 4. read_route_fix_state_from_pg: absent -> invalid state -> verified with route/change/shippedAt
    assert_eq!(route_fix_step_key(), RESPONSE_STEP_KINDS.fix_public_app);
    let absent = read_route_fix_state_from_pg(&pool, seeded.project_id, case_id).await?;
    assert!(!absent.is_verified);

    let check_row_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStepCheck" (
               "_id", "version", "projectId", "securityCaseId", "stepKey",
               "state", "evidence", "stateSince", "checkedAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, 'BogusState', '{}'::jsonb, $5, $5, 'System', $5, $5)"#,
    )
    .bind(check_row_id)
    .bind(seeded.project_id)
    .bind(case_id)
    .bind(route_fix_step_key())
    .bind(now)
    .execute(&pool)
    .await?;
    assert!(
        read_route_fix_state_from_pg(&pool, seeded.project_id, case_id)
            .await?
            .state
            .is_none()
    );

    let shipped_at = now - Duration::minutes(20);
    sqlx::query(
        r#"UPDATE "SecurityCaseStepCheck"
           SET "state" = 'Verified',
               "evidence" = $2
           WHERE "_id" = $1"#,
    )
    .bind(check_row_id)
    .bind(json!({
        "sentence": { "template": "Verified", "values": {} },
        "data": {
            "route": "/api/v2/items",
            "change": "v2.1.0",
            "shippedAt": shipped_at.to_rfc3339()
        }
    }))
    .execute(&pool)
    .await?;

    let verified = read_route_fix_state_from_pg(&pool, seeded.project_id, case_id).await?;
    assert!(verified.is_verified);
    assert_eq!(verified.route, "/api/v2/items");
    assert_eq!(verified.change, "v2.1.0");
    assert!(verified.shipped_at.is_some());
    Ok(())
}

struct StubStepCheck {
    step_kind: &'static str,
    return_none: bool,
}

#[async_trait]
impl StepCheck for StubStepCheck {
    fn kind(&self) -> &'static str {
        self.step_kind
    }

    fn interval_in_minutes(&self) -> i64 {
        15
    }

    async fn check(&self, _ctx: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        if self.return_none {
            return None;
        }
        Some(StepCheckResult {
            state: SecurityCaseStepCheckState::LooksDone,
            evidence: SecurityCaseStepCheckEvidence {
                sentence: plain_sentence("stub ok", Vec::<(&str, &str)>::new()),
                facts: Vec::new(),
                links: Vec::new(),
                docs_path: None,
                data: BTreeMap::new(),
            },
            recheck_in_minutes: Some(10),
        })
    }
}

#[tokio::test]
async fn live_evidence_memoization_missing_ch_and_runner_edge_cases() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(CH_TABLES).await?);
    let service = build_service(&pool).await?;
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let now = Utc::now();
    let opened_at = now - Duration::minutes(30);

    let case_id = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 99,
            grouping_key: "ip:198.51.100.88",
            entities: json!([{ "type": "IP Address", "value": "198.51.100.88" }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    let step_case = StepCheckCase {
        project_id: seeded.project_id,
        security_case_id: case_id,
        created_at: opened_at,
        first_detected_at: Some(opened_at),
        last_detected_at: Some(opened_at),
        entities: Vec::new(),
        matches: None,
        plan: ResponsePlan {
            steps: Vec::new(),
            done: 0,
            total: 0,
            checked: 0,
            is_ready_to_mark_contained: false,
            is_containment_verified: false,
            regressed_step_keys: Vec::new(),
        },
        has_incident: false,
    };

    // 1. LiveStepCheckEvidence without ClickHouse -> clean Failed error + Debug impls
    let deps_no_ch = LiveEvidenceDeps {
        pool: pool.clone(),
        service: Arc::clone(&service),
        clickhouse: None,
        cache: None,
        clouds: None,
        transport: ScriptedTransport::new(|_| status_json(404, json!({}))),
        encryption_secret: Some(TEST_SECRET.to_string()),
        previous_encryption_secret: None,
    };
    let ev_no_ch = LiveStepCheckEvidence::new(deps_no_ch.clone(), step_case.clone(), now);
    assert!(format!("{deps_no_ch:?}").contains("LiveEvidenceDeps"));
    assert!(format!("{ev_no_ch:?}").contains("LiveStepCheckEvidence"));
    assert!(ev_no_ch.read_address_coverage().await.is_err());

    // 2. LiveStepCheckEvidence with ClickHouse -> call every method twice to exercise memoization hits
    let deps_ch = LiveEvidenceDeps {
        clickhouse: Some(ch.clone()),
        ..deps_no_ch
    };
    let ev = LiveStepCheckEvidence::new(deps_ch.clone(), step_case, now);
    for _ in 0..2 {
        let _ = ev
            .read_address_requests("198.51.100.88", opened_at, now, None)
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev
            .count_address_requests("198.51.100.88", opened_at, now)
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev
            .read_address_coverage()
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev
            .read_address_blocks("198.51.100.88")
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev
            .read_indicator_blocks("evil.example")
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev
            .read_user_state("alice@acme.com")
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev
            .read_host_state("web-01")
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev.read_monitors_down().await.map_err(|e| e.to_string())?;
        let _ = ev
            .read_address_facts("198.51.100.88")
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev
            .read_fix_changes(&[], opened_at)
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev
            .read_account_credentials("alice@acme.com", opened_at)
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev
            .read_account_mfa("alice@acme.com")
            .await
            .map_err(|e| e.to_string())?;
        let _ = ev.read_kept_events().await.map_err(|e| e.to_string())?;
    }

    // Seed SecurityCaseTask rows (one valid + one empty responseStepKey) & SecurityPlaybook (empty name + steps)
    sqlx::query(
        r#"INSERT INTO "SecurityCaseTask" (
               "_id", "version", "projectId", "securityCaseId", "title", "responseStepKey",
               "isDone", "doneAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, $4, 'Block IP', 'contain:block-ip:198.51.100.88', TRUE, NOW(), 'System', NOW(), NOW()),
           ($2, 1, $3, $4, 'Ad hoc note', '', FALSE, NULL, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(case_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" (
               "_id", "version", "projectId", "name", "steps", "isEnabled",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, '', $3, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(json!([
        { "action": "Suspend Okta User" },
        { "action": "Suspend Okta User" }
    ]))
    .execute(&pool)
    .await?;

    // 3. Runner: with_checks (None check + LooksDone check), non-due step skipped on immediate second run,
    //    and CAS lease contention when another worker holds nextStepCheckAt in the future.
    let runner = SecurityCaseStepCheckRunner::new(deps_ch).with_checks(vec![
        Arc::new(StubStepCheck {
            step_kind: RESPONSE_STEP_KINDS.block_ip,
            return_none: false,
        }),
        Arc::new(StubStepCheck {
            step_kind: RESPONSE_STEP_KINDS.requests,
            return_none: true,
        }),
    ]);
    let first = runner
        .check_case_now(seeded.project_id, case_id, now)
        .await?;
    assert!(first.is_claimed);
    assert_eq!(
        first.checked_step_keys,
        vec!["contain:block-ip:198.51.100.88"]
    );

    // Subsequent check_due_cases when nextStepCheckAt > now -> 0 cases claimed
    assert_eq!(runner.check_due_cases(now).await?, 0);

    // Executor builders + unexpected job error
    let cache = Arc::new(LocalCacheBackend::new(128));
    let env = Arc::new(EnvSource::from_pairs([("ENCRYPTION_SECRET", TEST_SECRET)]));
    let exec_deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache).with_env(env);
    let clouds = Arc::new(
        Clouds::local(
            "http://127.0.0.1:9",
            AwsKeys {
                access_key_id: "AKIA1".to_string(),
                secret_access_key: "sec".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| format!("clouds: {e}"))?,
    );
    let executor = SecurityCaseStepCheckExecutor::new(exec_deps)
        .with_realtime(Arc::new(RecordingRealtime::default()) as Arc<dyn RealtimeEventEmitter>)
        .with_clouds(clouds)
        .with_transport(
            ScriptedTransport::new(|_| status_json(404, json!({}))) as Arc<dyn ConnectorTransport>
        );
    let _runner_ref = executor.runner();
    let other_spec =
        find_job_spec("SecurityEvents:EraseUsers", false).ok_or("missing EraseUsers spec")?;
    let bad_job = executor
        .execute(
            other_spec,
            &WorkerJobContext::new(
                "SecurityEvents:EraseUsers",
                other_spec.queue,
                json!({}),
                JobDeadline::none(),
            ),
        )
        .await;
    assert!(bad_job.is_err());

    // Missing securityCaseId with valid projectId -> dropped cleanly
    let now_spec = find_job_spec(CHECK_RESPONSE_STEPS_NOW_JOB, false).ok_or("missing now spec")?;
    let partial = executor
        .execute(
            now_spec,
            &WorkerJobContext::new(
                CHECK_RESPONSE_STEPS_NOW_JOB,
                now_spec.queue,
                json!({ "data": { "projectId": seeded.project_id.to_string() } }),
                JobDeadline::none(),
            ),
        )
        .await?;
    assert!(partial.summary.contains("Dropped"));
    Ok(())
}
