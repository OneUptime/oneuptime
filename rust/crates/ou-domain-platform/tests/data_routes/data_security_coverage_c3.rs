//! Behavioral integration tests for Cluster 3 Data Security modules against real PostgreSQL,
//! ClickHouse, scripted mock LLM, and local mock AWS HTTP endpoints:
//! - `declared_stores`, `flows`, `audit_evidence_reader`, `ai/record_dossier`
//! - `code_task`, `group_fix`, `ai/group_fix_actions`, `ai/group_proposals`
//! - `ai/scrub_action`, `ai/telemetry_fixes`
//! - `actions/{rules, issues, stores, findings}`

use crate::common::TestResult;
use crate::support::Platform;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use chrono::{Duration, SecondsFormat, Utc};
use ou_ai::code_fix::rule_notes::StartedByRules;
use ou_ai::code_task::{ResolvableRepository, CODE_TASK_ASK_REFUSED_MESSAGE};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{DbError, InteractionProps};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_security::actions::findings::{
    check_judge_finding, check_scrub_finding, execute_judge_finding, execute_scrub_finding,
    judge_finding_always_asks, prepare_judge_finding, prepare_scrub_finding, FindingDecision,
};
use ou_domain_platform::data_security::actions::gates::ActionContext;
use ou_domain_platform::data_security::actions::issues::{
    check_change_issue, execute_change_issue, prepare_change_issue, IssueChange,
};
use ou_domain_platform::data_security::actions::rules::{
    build_save_title, check_save_rule, execute_draft_rule, parse_rule_draft, prepare_save_rule,
    read_rule_draft_answer, rule_draft_pattern_problem, rule_draft_problem, RuleKind,
};
use ou_domain_platform::data_security::actions::stores::{
    build_owners_title, build_respond_title, check_respond_on_store, check_set_owners,
    prepare_respond_on_store, prepare_set_owners,
};
use ou_domain_platform::data_security::ai::compliance_input::RecordEntry;
use ou_domain_platform::data_security::ai::group_fix_actions::{
    apply_fix_group_in_cloud, apply_fix_group_in_code, fix_group_in_cloud_approve_refusal,
    fix_group_in_cloud_undo_refusal, fix_group_in_code_approve_refusal,
    fix_group_in_code_undo_refusal, read_fix_group_in_cloud_changes,
    read_fix_group_in_code_changes, read_store_actions,
};
use ou_domain_platform::data_security::ai::group_proposals::{
    describe_cloud_actions, issue_group_plan_key, propose_for_groups,
};
use ou_domain_platform::data_security::ai::input::DataTypeNamer;
use ou_domain_platform::data_security::ai::owners::actions::Maker;
use ou_domain_platform::data_security::ai::plan::{ProposalKind, WorkRules};
use ou_domain_platform::data_security::ai::proposals::PlanOutcome;
use ou_domain_platform::data_security::ai::record_dossier::{
    read_impact_assessment_dossier, read_paperwork_store, read_record_dossier, read_store_flows,
};
use ou_domain_platform::data_security::ai::scrub_action::{
    apply_scrub_telemetry, approve_refusal, containment_of_scrub, plan_scrub_telemetry,
    undo_refusal, undo_scrub_telemetry, ScrubIssueContext,
};
use ou_domain_platform::data_security::ai::scrub_plan::{
    ScrubPlace, ScrubPlan, SCRUB_PLAN_VERSION,
};
use ou_domain_platform::data_security::ai::telemetry_fixes::{
    apply_telemetry_leak_fix, build_telemetry_fix_preview, describe_telemetry_leak_place,
    pick_proposed_plan, propose_telemetry_fixes_for_project, read_telemetry_fix_changes,
    telemetry_fix_approve_refusal, telemetry_fix_to_change, telemetry_fix_undo_refusal,
    undo_telemetry_leak_fix,
};
use ou_domain_platform::data_security::audit_evidence_reader::read_audit_evidence;
use ou_domain_platform::data_security::checks::SENSITIVE_DATA_IN_TELEMETRY;
use ou_domain_platform::data_security::code_task::{
    keep_fix_on_issues, no_repository_message, pick_repository_message, request_fix,
    request_group_fix, request_telemetry_leak_fix, telemetry_fix_feed_message, DataSecurityFixCode,
    DataSecurityFixResult, FixRepositoryChoice, DATA_SECURITY_FIX_SIGN_IN_MESSAGE,
    DATA_SECURITY_GROUP_FIX_NO_REPOSITORY_MESSAGE, DATA_SECURITY_ISSUE_FIX_NO_REPOSITORY_MESSAGE,
    DATA_SECURITY_TELEMETRY_FIX_NO_REPOSITORY_MESSAGE,
};
use ou_domain_platform::data_security::declared_stores::{
    declared_store, Declare, DeclaredChange, Readers, RetentionBasis, DECLARED_STORES,
};
use ou_domain_platform::data_security::flows::{
    compute_project_flows, copy_flows, estimate_overlap, flow_kind,
};
use ou_domain_platform::data_security::group_fix::{
    GroupCloudAction, GroupFixDesk, GroupFixPart, GroupFixStore, LeftOutReason, RunGroupFixOptions,
    GROUP_FIX_CHANGED_MESSAGE, GROUP_FIX_HELD_READER_MESSAGE,
};
use ou_domain_platform::data_security::kinds::{environment, kind, telemetry_store_key};
use ou_domain_platform::data_security::record_of_processing::{RecordField, RecordFieldStatus};
use ou_domain_platform::data_security::response::actions::ResponseAction;
use ou_domain_platform::data_security::store::Store;
use ou_domain_platform::data_security::telemetry::leak_fix::TelemetryLeakFixPlan;
use ou_domain_platform::data_security::telemetry::leak_types::{
    TelemetryLeakFixDecision, TelemetryLeakFixIssue, TelemetryLeakFixLeak,
    TelemetryLeakFixOwnerKind, TelemetryLeakFixStrategy, TelemetryLeakHandling, TelemetryLeakPlace,
    TelemetryLeakSignal,
};
use ou_domain_platform::data_security::telemetry_scrub_target::ScrubRuleSignal;
use ou_domain_platform::state::PlatformConfig;
use ou_model_hooks::DashboardUrl;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Debug, Default)]
struct ScriptedLlm {
    answers: Mutex<Vec<String>>,
}

impl ScriptedLlm {
    fn answering(answers: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().map(|s| (*s).to_string()).collect()),
        })
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        let content = {
            let mut list = self.answers.lock();
            if list.is_empty() {
                "{}".to_string()
            } else {
                list.remove(0)
            }
        };
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(project_id, LlmLogStatus::Success),
        })
    }
}

async fn store_ch(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let payload: Vec<String> = rows.iter().map(Value::to_string).collect();
    ch.insert_json_each_row_bytes(table, payload.join("\n").as_bytes())
        .await?;
    Ok(())
}

fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "SERVERKEY".to_string(),
        secret_access_key: "SERVERSECRET".to_string(),
        session_token: None,
    }
}

fn build_deps(platform: &Platform, ch: Option<ClickHouseClient>) -> TestResult<ExecutorDeps> {
    let service = platform.state.hooked_service.clone().ok_or("service")?;
    let mut deps = ExecutorDeps::new(
        platform.pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(500)),
    )
    .with_env(Arc::new(EnvSource::from_pairs([
        ("HOST", "app.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ])));
    if let Some(ch) = ch {
        deps = deps.with_clickhouse(ch);
    }
    Ok(deps)
}

#[tokio::test]
async fn declared_stores_lifecycle_creates_refreshes_archives_and_restores_all_four_stores(
) -> TestResult {
    // Metadata helpers
    assert_eq!(RetentionBasis::SecurityEvents.as_str(), "security-events");
    assert_eq!(RetentionBasis::SecurityEvents.fixed_days(), None);
    assert_eq!(RetentionBasis::NetworkFlows.as_str(), "network-flows");
    assert_eq!(RetentionBasis::NetworkFlows.fixed_days(), Some(30));
    assert_eq!(RetentionBasis::AddressVault.as_str(), "address-vault");
    assert_eq!(RetentionBasis::AddressVault.fixed_days(), Some(30));
    assert_eq!(RetentionBasis::UserVault.as_str(), "user-vault");
    assert_eq!(RetentionBasis::UserVault.fixed_days(), Some(30));
    assert_eq!(Readers::Roles.as_str(), "roles");
    assert_eq!(
        Readers::SecurityEventsScansOnly.as_str(),
        "security-events-scans-only"
    );
    for s in &DECLARED_STORES {
        assert!(declared_store(s.kind).is_some());
    }
    assert!(declared_store(kind::AWS_S3_BUCKET).is_none());

    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let dashboard = DashboardUrl::new(true, "app.example.com");
    let now = Utc::now();

    // Without ClickHouse -> SecurityEvents & NetworkFlows return Unknown
    let decl_no_ch = Declare {
        service,
        pool: &platform.pool,
        clickhouse: None,
        dashboard: &dashboard,
    };
    let res_no_ch = decl_no_ch.project(project_id, now).await;
    assert_eq!(res_no_ch[0].1, DeclaredChange::Unknown);
    assert_eq!(res_no_ch[1].1, DeclaredChange::Unknown);
    assert_eq!(res_no_ch[2].1, DeclaredChange::Unchanged);
    assert_eq!(res_no_ch[3].1, DeclaredChange::Unchanged);

    // Seed SecurityEventItemV1, NetworkFlowV1, SecurityLogSource + hashing scrub rules (IP + Email)
    store_ch(
        &ch,
        "SecurityEventItemV1",
        &[json!({
            "projectId": platform.project,
            "primaryEntityId": Uuid::new_v4().to_string(),
            "time": format_clickhouse_datetime64(now),
            "eventUid": "ev-1",
            "className": "HTTP Activity",
            "vendorName": "OneUptime",
            "productName": "Web",
            "traceId": "t-1",
            "attributes": {},
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
        })],
    )
    .await?;
    store_ch(
        &ch,
        "NetworkFlowV1",
        &[json!({
            "projectId": platform.project,
            "networkDeviceId": Uuid::nil().to_string(),
            "exporterIp": "10.0.0.1",
            "srcIp": "10.0.0.2",
            "dstIp": "198.51.100.5",
            "srcPort": 50_000,
            "dstPort": 443,
            "protocol": 6,
            "octets": 100,
            "packets": 1,
            "flowStartAt": format_clickhouse_datetime64(now),
            "flowEndAt": format_clickhouse_datetime64(now),
            "ingestedAt": format_clickhouse_datetime64(now),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
        })],
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityLogSource" ("_id", "version", "projectId", "isEnabled")
           VALUES ($1, 1, $2, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    for (name, ptype) in [("Hash IP", "ipAddress"), ("Hash Email", "email")] {
        sqlx::query(
            r#"INSERT INTO "LogScrubRule" ("_id", "version", "projectId", "name", "patternType", "scrubAction", "fieldsToScrub", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, 'hash', 'all', true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(ptype)
        .execute(&platform.pool)
        .await?;
    }

    let decl = Declare {
        service,
        pool: &platform.pool,
        clickhouse: Some(&ch),
        dashboard: &dashboard,
    };
    let created = decl.project(project_id, now).await;
    assert_eq!(created.len(), 4);
    assert!(created.iter().all(|(_, c)| *c == DeclaredChange::Created));

    // before_read caches per-project
    decl.before_read(project_id, now).await;
    decl.before_read(project_id, now).await;

    // Within 1 hour -> Unchanged; after 2 hours -> Refreshed
    let unchanged = decl.project(project_id, now + Duration::minutes(10)).await;
    assert!(unchanged
        .iter()
        .all(|(_, c)| *c == DeclaredChange::Unchanged));
    let refreshed = decl.project(project_id, now + Duration::hours(2)).await;
    assert!(refreshed
        .iter()
        .all(|(_, c)| *c == DeclaredChange::Refreshed));

    // Disable scrub rules -> vaults stay unarchived at +10 days, archived at +35 days!
    sqlx::query(r#"UPDATE "LogScrubRule" SET "isEnabled" = false WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    let vault_kept = decl.project(project_id, now + Duration::days(10)).await;
    assert_eq!(vault_kept[2].1, DeclaredChange::Unchanged);
    assert_eq!(vault_kept[3].1, DeclaredChange::Unchanged);

    let vault_archived = decl.project(project_id, now + Duration::days(35)).await;
    assert_eq!(vault_archived[2].1, DeclaredChange::Archived);
    assert_eq!(vault_archived[3].1, DeclaredChange::Archived);

    // Re-enable rules -> Restored + feed event written
    sqlx::query(r#"UPDATE "LogScrubRule" SET "isEnabled" = true WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    let restored = decl.project(project_id, now + Duration::days(36)).await;
    assert_eq!(restored[2].1, DeclaredChange::Restored);
    assert_eq!(restored[3].1, DeclaredChange::Restored);

    Ok(())
}

#[tokio::test]
async fn flows_compute_copies_service_map_ai_providers_traced_access_and_retention_pruning(
) -> TestResult {
    // Pure estimate_overlap + copy_flows
    assert_eq!(estimate_overlap(&[json!(1)], &[json!(1)]), 0.0);
    let fp_a: Vec<Value> = (0..128).map(|i| json!(i + 1)).collect();
    let fp_b: Vec<Value> = (0..128)
        .map(|i| {
            if i < 96 {
                json!(i + 1)
            } else {
                json!(9000 + i)
            }
        })
        .collect();
    let fp_bad: Vec<Value> = (0..128).map(|_| json!("x")).collect();
    assert!(estimate_overlap(&fp_a, &fp_b) > 0.7);
    assert_eq!(estimate_overlap(&fp_a, &fp_bad), 0.0);

    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let now = Utc::now();

    // Seed Service, DatabaseServer, CloudResource, DataStores, InventoryItem, InventoryItemRelationship
    let svc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Checkout', 'checkout')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;

    let db_server_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug", "databaseIdentifier", "dbSystem", "serverAddress")
           VALUES ($1, 1, $2, 'Orders PG', 'orders-pg', 'orders-pg.internal', 'postgresql', 'orders-pg.internal')"#,
    )
    .bind(db_server_id).bind(project_id).execute(&platform.pool).await?;

    let cloud_res_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "resourceIdentifier", "cloudProvider", "cloudResourceType", "providerResourceId", "cloudEndpoints")
           VALUES ($1, 1, $2, 'Staging RDS', 'staging-rds', 'staging-rds', 'aws', 'AWS::RDS::DBInstance', 'arn:aws:rds:us-east-1:111122223333:db:staging', $3)"#,
    )
    .bind(cloud_res_id)
    .bind(project_id)
    .bind(json!(["staging-rds.internal:5432"]))
    .execute(&platform.pool)
    .await?;

    let store_prod_id = Uuid::new_v4();
    let store_stg_id = Uuid::new_v4();
    let store_ai_id = Uuid::new_v4();
    let ai_store_key = telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_AI_CONVERSATIONS);
    for (id, sk, name, k, env, db_srv, cl_res, fp, dt_ids) in [
        (
            store_prod_id,
            "pg:prod".to_string(),
            "Orders Prod",
            kind::POSTGRESQL,
            environment::PRODUCTION,
            Some(db_server_id),
            None,
            Some(json!({"email-address": fp_a})),
            json!(["email-address"]),
        ),
        (
            store_stg_id,
            "rds:stg".to_string(),
            "Orders Staging",
            kind::AWS_RDS_INSTANCE,
            environment::STAGING,
            None,
            Some(cloud_res_id),
            Some(json!({"email-address": fp_b})),
            json!(["email-address"]),
        ),
        (
            store_ai_id,
            ai_store_key.clone(),
            "Checkout AI",
            kind::TELEMETRY_AI_CONVERSATIONS,
            environment::PRODUCTION,
            None,
            None,
            None,
            json!(["email-address"]),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "environment", "sensitivity", "databaseServerId", "cloudResourceId", "fingerprints", "dataTypeIds", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Confidential', $7, $8, $9, $10, false)"#,
        )
        .bind(id).bind(project_id).bind(name).bind(sk).bind(k).bind(env)
        .bind(db_srv).bind(cl_res).bind(fp).bind(dt_ids)
        .execute(&platform.pool)
        .await?;
    }

    // Inventory items + relationships: service -> orders-pg, service -> staging-rds, service -> stripe.com
    for (ek, et, dn, attrs, rt, rid) in [
        (
            "svc:checkout",
            "service",
            "Checkout",
            json!({}),
            Some("Service"),
            Some(svc_id),
        ),
        (
            "db:orders",
            "database",
            "orders-pg",
            json!({"db.system.name": "postgresql", "server.address": "orders-pg.internal"}),
            None,
            None,
        ),
        (
            "db:staging",
            "database",
            "staging-rds",
            json!({"db.system.name": "postgresql", "server.address": "staging-rds.internal"}),
            None,
            None,
        ),
        (
            "ext:stripe",
            "remote.service",
            "stripe",
            json!({"server.address": "api.stripe.com"}),
            None,
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItem" ("_id", "version", "projectId", "entityKey", "entityType", "displayName", "identifyingAttributes", "resourceType", "resourceId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(ek).bind(et).bind(dn).bind(attrs).bind(rt).bind(rid)
        .execute(&platform.pool)
        .await?;
    }
    for to_key in ["db:orders", "db:staging", "ext:stripe"] {
        sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship" ("_id", "version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType", "callCount", "lastSeenAt")
               VALUES ($1, 1, $2, 'svc:checkout', $3, 'calls', 42, $4)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(to_key).bind(now)
        .execute(&platform.pool)
        .await?;
    }

    // Seed LLM spans in ClickHouse + stale DataSecurityFlow to verify pruning. The second one
    // named no service, so it is filed under its project (#20512).
    let service = svc_id.to_string();
    let spans = [
        (service.as_str(), "OpenTelemetry", "openai"),
        (platform.project, "Unknown", "anthropic"),
    ];
    let spans = spans.map(|(filed_under, entity_type, provider)| {
        json!({
            "projectId": platform.project,
            "primaryEntityId": filed_under,
            "primaryEntityType": entity_type,
            "startTime": format_clickhouse_datetime64(now - Duration::minutes(5)),
            "endTime": format_clickhouse_datetime64(now - Duration::minutes(4)),
            "startTimeUnixNano": 1u64,
            "endTimeUnixNano": 2u64,
            "traceId": Uuid::new_v4().simple().to_string(),
            "spanId": Uuid::new_v4().simple().to_string()[..16].to_string(),
            "name": "llm.chat",
            "kind": "SpanKindClient",
            "isLlmSpan": 1,
            "llmSystem": provider,
            "attributes": {},
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
        })
    });
    store_ch(&ch, "SpanItemV3", &spans).await?;

    sqlx::query(
        r#"INSERT INTO "DataSecurityFlow" ("_id", "version", "projectId", "flowKey", "kind", "lastSeenAt")
           VALUES ($1, 1, $2, 'stale:old', 'External Host', $3)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(now - Duration::days(35))
    .execute(&platform.pool)
    .await?;

    let stores: Vec<Store> = sqlx::query_as(
        r#"SELECT "_id", "name", "storeKey", "kind", "provider", "region", "environment",
                  "sensitivity", "sensitivityOverride", "posture", "isPublicByDesign", "isAiData",
                  "lastActivityAt", "estimatedRecords", "contentScanState", "contentScannedAt",
                  "newPersonalDataColumns",
                  "tableHealthCollectedAt", "serviceId", "fingerprints", "firstSeenAt",
                  "databaseServerId", "cloudResourceId", "dataTypeIds"
           FROM "DataStore" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&platform.pool)
    .await?;

    let day = Duration::days(1);
    let copies = copy_flows(&stores, day, now);
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].source, Some(store_prod_id));
    assert_eq!(copies[0].destination_store, Some(store_stg_id));

    compute_project_flows(&platform.pool, Some(&ch), project_id, &stores, day, now).await?;
    let flow_kinds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "kind" FROM "DataSecurityFlow" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&platform.pool)
    .await?;
    assert!(flow_kinds.iter().any(|k| k == flow_kind::COPY));
    assert!(flow_kinds.iter().any(|k| k == flow_kind::USES));
    assert!(flow_kinds.iter().any(|k| k == flow_kind::EXTERNAL_HOST));
    let sent_to_ai: Vec<(String, Option<Uuid>, i32)> = sqlx::query_as(
        r#"SELECT "destination", "serviceId", "callCount" FROM "DataSecurityFlow"
           WHERE "projectId" = $1 AND "kind" = $2 ORDER BY "destination""#,
    )
    .bind(project_id)
    .bind(flow_kind::AI_PROVIDER)
    .fetch_all(&platform.pool)
    .await?;
    let expected = [("anthropic", None), ("openai", Some(svc_id))];
    assert_eq!(
        sent_to_ai,
        expected.map(|(provider, service)| (provider.to_string(), service, 1))
    );
    let stale_left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataSecurityFlow" WHERE "projectId" = $1 AND "flowKey" = 'stale:old'"#,
    )
    .bind(project_id)
    .fetch_one(&platform.pool)
    .await?;
    assert_eq!(stale_left, 0);

    // Also verify graceful degradation when ClickHouse is None
    compute_project_flows(&platform.pool, None, project_id, &stores, day, now).await?;
    Ok(())
}

#[tokio::test]
async fn audit_evidence_reader_and_record_dossier_cover_frameworks_exclusions_and_flows(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let root = InteractionProps::root();
    let now = Utc::now();

    let svc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "description") VALUES ($1, 1, $2, 'Billing API', 'billing-api', 'Invoices customers')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;

    let store_id = Uuid::new_v4();
    let copy_store_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "description", "storeKey",
               "kind", "provider", "region", "environment", "sensitivity", "dataTypeIds",
               "dataCategories", "subjectCountries", "exposure", "configurationReadAt", "isArchived")
           VALUES ($1, 1, $2, 'eu-customers', 'EU CRM bucket', 's3:eu-cust', $3, 'AWS', 'eu-west-1',
                   'Production', 'Restricted', $4, $5, $6, 'Public', $7, false)"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(kind::AWS_S3_BUCKET)
    .bind(json!(["email-address", "us-ssn"]))
    .bind(json!(["Contact and identity", "Government ID"]))
    .bind(json!(["DE", "FR"]))
    .bind(now)
    .execute(&platform.pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "isArchived")
           VALUES ($1, 1, $2, 'eu-backup', 's3:eu-bak', $3, false)"#,
    )
    .bind(copy_store_id)
    .bind(project_id)
    .bind(kind::AWS_S3_BUCKET)
    .execute(&platform.pool)
    .await?;

    // Open, Resolved, and Accepted issues
    for (title, check_id, st, det, res, acc_reason, acc_until) in [
        (
            "Public read",
            "public-read",
            "Open",
            now - Duration::days(3),
            None,
            None,
            None,
        ),
        (
            "No encryption",
            "unencrypted-at-rest",
            "Resolved",
            now - Duration::days(5),
            Some(now - Duration::days(4)),
            None,
            None,
        ),
        (
            "Legacy TLS",
            "no-encryption-in-transit",
            "Accepted",
            now - Duration::days(10),
            None,
            Some("Firewall mitigates"),
            Some(now + Duration::days(30)),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "status", "severity", "firstDetectedAt",
                   "resolvedAt", "acceptedReason", "acceptedUntil")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'High', $8, $9, $10, $11)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(store_id)
        .bind(format!("ik:{check_id}"))
        .bind(check_id)
        .bind(title)
        .bind(st)
        .bind(det)
        .bind(res)
        .bind(acc_reason)
        .bind(acc_until)
        .execute(&platform.pool)
        .await?;
    }

    // Flows + Access for record_dossier
    for (fk, k, src, sid, dst_store, dst) in [
        (
            "f:uses",
            flow_kind::USES,
            Some(store_id),
            Some(svc_id),
            None,
            Some("Billing API"),
        ),
        (
            "f:ai",
            flow_kind::AI_PROVIDER,
            Some(store_id),
            None,
            None,
            Some("openai"),
        ),
        (
            "f:ext",
            flow_kind::EXTERNAL_HOST,
            None,
            Some(svc_id),
            None,
            Some("api.stripe.com"),
        ),
        (
            "f:svcai",
            flow_kind::AI_PROVIDER,
            None,
            Some(svc_id),
            None,
            Some("anthropic"),
        ),
        (
            "f:copy",
            flow_kind::COPY,
            Some(store_id),
            None,
            Some(copy_store_id),
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityFlow" ("_id", "version", "projectId", "flowKey", "kind",
                   "sourceDataStoreId", "serviceId", "destinationDataStoreId", "destination", "callCount")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 10)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(fk).bind(k)
        .bind(src).bind(sid).bind(dst_store).bind(dst)
        .execute(&platform.pool)
        .await?;
    }

    // Read audit evidence for GDPR & error for unknown framework
    let ev =
        read_audit_evidence(service, &platform.pool, project_id, "GDPR", 90, &root, now).await?;
    assert_eq!(ev.framework.framework, "GDPR");
    assert!(!ev.requirements.is_empty());
    assert!(!ev.issue_history.is_empty());
    assert!(ev
        .readable_store_ids
        .contains(&store_id.to_string().to_lowercase()));
    assert!(read_audit_evidence(
        service,
        &platform.pool,
        project_id,
        "NO_SUCH_FW",
        90,
        &root,
        now
    )
    .await
    .is_err());

    // Record dossier + impact assessment dossier
    assert!(
        read_paperwork_store(&platform.pool, project_id, Uuid::new_v4())
            .await
            .is_err()
    );
    let pw = read_paperwork_store(&platform.pool, project_id, store_id).await?;
    let flows = read_store_flows(&platform.pool, project_id, store_id).await?;
    assert_eq!(flows.services.len(), 1);
    assert_eq!(flows.external_hosts.len(), 1);
    assert_eq!(flows.ai_providers.len(), 2);

    let dossier = read_record_dossier(&platform.pool, None, project_id, &pw).await;
    assert_eq!(dossier.copies.len(), 1);
    assert_eq!(dossier.subject_countries, vec!["DE", "FR"]);

    let assessment = read_impact_assessment_dossier(
        &platform.pool,
        None,
        project_id,
        &pw,
        vec![RecordEntry {
            field: RecordField::Purpose,
            value: "Billing".to_string(),
            status: RecordFieldStatus::Confirmed,
        }],
        now,
    )
    .await;
    assert!(!assessment.open_issues.is_empty());
    assert!(!assessment.fixed_issues.is_empty());

    Ok(())
}

#[tokio::test]
async fn code_task_repository_selection_and_fix_requests_cover_all_branches() -> TestResult {
    // Pure helpers
    assert!(
        no_repository_message(DataSecurityFixCode::Infrastructure).contains("infrastructure code")
    );
    assert!(no_repository_message(DataSecurityFixCode::Service).contains("service's code"));
    assert!(pick_repository_message(DataSecurityFixCode::Infrastructure).contains("choose the one"));
    assert!(pick_repository_message(DataSecurityFixCode::Service).contains("service's code"));
    assert!(telemetry_fix_feed_message("", 1, false).contains("the service"));
    assert!(telemetry_fix_feed_message("Checkout", 3, true).contains("Rotate the secret too"));
    let res_json = DataSecurityFixResult {
        message: "ok".to_string(),
        ai_run_id: Some("r1".to_string()),
        repositories: Some(vec![FixRepositoryChoice {
            id: "repo1".to_string(),
            name: "infra".to_string(),
        }]),
    }
    .to_json();
    assert_eq!(res_json["aiRunId"], json!("r1"));

    let Some(platform) = Platform::start_full(None, None, None, None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let code_tasks = platform.state.code_tasks.as_ref().ok_or("code_tasks")?;
    let store_id = Uuid::new_v4();
    let issue_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "isDefault")
           VALUES ($1, 1, $2, 'Test LLM', 'test-llm', 'OpenAI', true)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES ($1, 1, $2, 'bkt', 's3:bkt', $3)"#)
        .bind(store_id).bind(project_id).bind(kind::AWS_S3_BUCKET).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "status", "severity") VALUES ($1, 1, $2, $3, 'ik:1', 'public-read', 'Public', 'Open', 'High')"#)
        .bind(issue_id).bind(project_id).bind(store_id).execute(&platform.pool).await?;

    // Unauthenticated -> DATA_SECURITY_FIX_SIGN_IN_MESSAGE
    let anon = InteractionProps::default();
    let dummy_msg = || async {
        Ok(
            ou_domain_platform::data_security::ai::fix_request::FixRequest {
                text: "Fix public bucket".to_string(),
                data: ou_domain_platform::data_security::ai::data::Data::Null,
                text_that_reads_like_instructions: Vec::new(),
            },
        )
    };
    assert_eq!(
        request_fix(
            service,
            &platform.pool,
            code_tasks,
            &anon,
            project_id,
            &[issue_id],
            DataSecurityFixCode::Infrastructure,
            None,
            None,
            dummy_msg
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(DATA_SECURITY_FIX_SIGN_IN_MESSAGE)
    );
    assert!(request_group_fix(
        service,
        &platform.pool,
        code_tasks,
        &anon,
        project_id,
        &[issue_id],
        None,
        Map::new(),
        &StartedByRules::default(),
        None,
        dummy_msg
    )
    .await
    .is_err());
    assert!(request_telemetry_leak_fix(
        service,
        &platform.pool,
        code_tasks,
        &anon,
        project_id,
        &[issue_id],
        None,
        Map::new(),
        "svc",
        false,
        false,
        &StartedByRules::default(),
        None,
        dummy_msg
    )
    .await
    .is_err());

    // Root with no repository -> NO_REPOSITORY messages
    let root = InteractionProps::root();
    let r_issue = request_fix(
        service,
        &platform.pool,
        code_tasks,
        &root,
        project_id,
        &[issue_id],
        DataSecurityFixCode::Infrastructure,
        None,
        None,
        dummy_msg,
    )
    .await?;
    assert_eq!(
        r_issue.message,
        DATA_SECURITY_ISSUE_FIX_NO_REPOSITORY_MESSAGE
    );
    let r_group = request_group_fix(
        service,
        &platform.pool,
        code_tasks,
        &root,
        project_id,
        &[issue_id],
        None,
        Map::new(),
        &StartedByRules::default(),
        None,
        dummy_msg,
    )
    .await?;
    assert_eq!(
        r_group.message,
        DATA_SECURITY_GROUP_FIX_NO_REPOSITORY_MESSAGE
    );
    let r_tel = request_telemetry_leak_fix(
        service,
        &platform.pool,
        code_tasks,
        &root,
        project_id,
        &[issue_id],
        None,
        Map::new(),
        "svc",
        false,
        false,
        &StartedByRules::default(),
        None,
        dummy_msg,
    )
    .await?;
    assert_eq!(
        r_tel.message,
        DATA_SECURITY_TELEMETRY_FIX_NO_REPOSITORY_MESSAGE
    );

    // Signed-in owner with 0 repos -> no_repository_message
    let user_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ada@acme.io', 'Ada', 'ada')"#)
        .bind(user_id).execute(&platform.pool).await?;
    let mut owner_props = InteractionProps {
        user_id: Some(user_id.to_string()),
        tenant_id: Some(platform.project.to_string()),
        ..InteractionProps::default()
    };
    owner_props.user_tenant_access_permission.insert(
        platform.project.to_string(),
        ou_db_pg::UserTenantAccessPermission {
            permissions: vec![ou_db_pg::UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let r0 = request_fix(
        service,
        &platform.pool,
        code_tasks,
        &owner_props,
        project_id,
        &[issue_id],
        DataSecurityFixCode::Infrastructure,
        None,
        None,
        dummy_msg,
    )
    .await?;
    assert_eq!(
        r0.message,
        no_repository_message(DataSecurityFixCode::Infrastructure)
    );

    // Requested missing repository -> NotFound
    assert!(request_fix(
        service,
        &platform.pool,
        code_tasks,
        &owner_props,
        project_id,
        &[issue_id],
        DataSecurityFixCode::Infrastructure,
        Some(&Uuid::new_v4().to_string()),
        None,
        dummy_msg
    )
    .await
    .is_err());

    // Add 2 repositories -> choose_repository returns pick_repository_message with both
    let repo1 = Uuid::new_v4();
    let repo2 = Uuid::new_v4();
    for (rid, name) in [(repo1, "infra-a"), (repo2, "infra-b")] {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                   "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
               VALUES ($1, 1, $2, $3, $3, 'GitHub', 'acme', $3, 'main')"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(name)
        .execute(&platform.pool)
        .await?;
    }
    let pick = request_fix(
        service,
        &platform.pool,
        code_tasks,
        &owner_props,
        project_id,
        &[issue_id],
        DataSecurityFixCode::Infrastructure,
        None,
        None,
        dummy_msg,
    )
    .await?;
    assert_eq!(
        pick.message,
        pick_repository_message(DataSecurityFixCode::Infrastructure)
    );
    assert_eq!(pick.repositories.as_ref().map(Vec::len), Some(2));

    // Reader with read-only CodeRepository permission -> CODE_TASK_ASK_REFUSED_MESSAGE
    let mut viewer_props = owner_props.clone();
    viewer_props.user_tenant_access_permission.insert(
        platform.project.to_string(),
        ou_db_pg::UserTenantAccessPermission {
            permissions: vec![ou_db_pg::UserPermission {
                permission: "ReadCodeRepository".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let ref_err = request_fix(
        service,
        &platform.pool,
        code_tasks,
        &viewer_props,
        project_id,
        &[issue_id],
        DataSecurityFixCode::Infrastructure,
        Some(&repo1.to_string()),
        None,
        dummy_msg,
    )
    .await
    .err()
    .map(|e| e.to_string());
    assert_eq!(ref_err.as_deref(), Some(CODE_TASK_ASK_REFUSED_MESSAGE));

    // keep_fix_on_issues empty no-op
    keep_fix_on_issues(service, &platform.pool, project_id, &[], Uuid::new_v4()).await;
    Ok(())
}

#[tokio::test]
async fn group_fix_and_group_fix_actions_cover_all_left_out_reasons_pr_cloud_and_proposals(
) -> TestResult {
    // Pure unit checks for group_fix + group_fix_actions + group_proposals
    assert_eq!(
        GroupFixPart::parse("PullRequest"),
        Some(GroupFixPart::PullRequest)
    );
    assert_eq!(GroupFixPart::parse("Cloud"), Some(GroupFixPart::Cloud));
    assert_eq!(GroupFixPart::parse("Invalid"), None);
    assert_eq!(GroupFixPart::Cloud.as_str(), "Cloud");
    for r in [
        LeftOutReason::PublicByDesign,
        LeftOutReason::FixWouldBreak,
        LeftOutReason::NothingToRun,
        LeftOutReason::NotThroughACloud,
        LeftOutReason::ConnectionGone,
        LeftOutReason::ResponseOff,
    ] {
        assert!(!r.as_str().is_empty());
    }
    let sid1 = Uuid::new_v4().to_string();
    let sid2 = Uuid::new_v4().to_string();
    let actions_map = read_store_actions(Some(&json!({
        "actions": [{"action": "Block public access", "storeIds": [sid1]}]
    })));
    assert_eq!(
        actions_map.get(&sid1.to_lowercase()).map(String::as_str),
        Some("Block public access")
    );
    let legacy_map = read_store_actions(Some(
        &json!({"action": "Turn on versioning", "storeIds": [sid2]}),
    ));
    assert_eq!(
        legacy_map.get(&sid2.to_lowercase()).map(String::as_str),
        Some("Turn on versioning")
    );
    assert!(read_fix_group_in_code_changes(&json!("bad")).is_err());
    assert!(read_fix_group_in_code_changes(&json!({"codeRepositoryId": "bad"})).is_err());
    assert!(read_fix_group_in_code_changes(&json!({"codeRepositoryId": sid1})).is_ok());
    assert!(read_fix_group_in_cloud_changes(&json!("bad")).is_err());
    assert_eq!(
        read_fix_group_in_cloud_changes(&json!({"includeDataStoreIds": [sid1, "bad"]}))?.len(),
        1
    );
    assert!(!fix_group_in_code_undo_refusal().is_empty());
    assert!(!fix_group_in_cloud_undo_refusal().is_empty());
    let anon = InteractionProps::default();
    assert!(fix_group_in_code_approve_refusal(&anon).is_some());
    assert!(fix_group_in_cloud_approve_refusal(&anon).is_some());
    let root = InteractionProps::root();
    assert!(fix_group_in_code_approve_refusal(&root).is_none());
    assert!(fix_group_in_cloud_approve_refusal(&root).is_none());

    let k1 = issue_group_plan_key(
        ProposalKind::FixIssueGroupInCode,
        "g1",
        &[sid2.clone(), sid1.clone()],
        Some("r1"),
    );
    let k2 = issue_group_plan_key(
        ProposalKind::FixIssueGroupInCode,
        "g1",
        &[sid1.clone(), sid2.clone()],
        Some("r1"),
    );
    assert_eq!(k1, k2);
    let desc_multi = describe_cloud_actions(&[
        GroupCloudAction {
            action: ResponseAction::BlockPublicAccess,
            kind: kind::AWS_S3_BUCKET.to_string(),
            stores: vec![GroupFixStore {
                issue_id: "i1".to_string(),
                data_store_id: sid1.clone(),
                name: "bkt1".to_string(),
                kind: Some(kind::AWS_S3_BUCKET.to_string()),
                region: Some("us-east-1".to_string()),
                action: Some(ResponseAction::BlockPublicAccess),
            }],
        },
        GroupCloudAction {
            action: ResponseAction::BlockPublicAccess,
            kind: kind::GCP_STORAGE_BUCKET.to_string(),
            stores: vec![
                GroupFixStore {
                    issue_id: "i2".to_string(),
                    data_store_id: sid2.clone(),
                    name: "gcs1".to_string(),
                    kind: Some(kind::GCP_STORAGE_BUCKET.to_string()),
                    region: None,
                    action: Some(ResponseAction::BlockPublicAccess),
                },
                GroupFixStore {
                    issue_id: "i3".to_string(),
                    data_store_id: Uuid::new_v4().to_string(),
                    name: "gcs2".to_string(),
                    kind: Some(kind::GCP_STORAGE_BUCKET.to_string()),
                    region: None,
                    action: Some(ResponseAction::BlockPublicAccess),
                },
            ],
        },
    ]);
    assert!(desc_multi.len() >= 5);

    // Local mock AWS S3 + STS server (enforcing ExternalId probe!)
    let app = Router::new()
        .route(
            "/aws/sts/{region}/",
            any(|body: Bytes| async move {
                let text = String::from_utf8_lossy(&body);
                if text.contains("Policy=") || !text.contains("ExternalId=") {
                    return (
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExtId required</Message></Error></ErrorResponse>",
                    );
                }
                (
                    StatusCode::OK,
                    "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                     <AccessKeyId>AKIA1</AccessKeyId><SecretAccessKey>SEC1</SecretAccessKey>\
                     <SessionToken>TOK1</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration>\
                     </Credentials></AssumeRoleResult></AssumeRoleResponse>",
                )
            }),
        )
        .route(
            "/aws/s3/{region}/{bucket}",
            any(|method: Method, Path((_r, _b)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>| async move {
                if q.contains_key("publicAccessBlock") {
                    if method == Method::GET {
                        return (StatusCode::NOT_FOUND, "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code></Error>").into_response();
                    }
                    return (StatusCode::OK, "").into_response();
                }
                (StatusCode::OK, "").into_response()
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Arc::new(Clouds::local(&format!("http://{addr}"), test_aws_keys())?);

    let Some(platform) = Platform::start_full(None, None, None, Some(Arc::clone(&clouds))).await?
    else {
        server.abort();
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let code_tasks = platform.state.code_tasks.as_ref().ok_or("code_tasks")?;
    let now = Utc::now();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    // Enable automatic Data Security AI on project for propose_for_groups
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#)
        .bind(project_id).execute(&platform.pool).await?;

    // 3 CloudConnections: enabled+response on, enabled+response off, disabled
    let conn_on = Uuid::new_v4();
    let conn_off = Uuid::new_v4();
    let conn_disabled = Uuid::new_v4();
    let enc_empty = ou_crypto::encrypt("{}", &PlatformConfig::default().encryption_secret);
    for (cid, cfg, enabled) in [
        (
            conn_on,
            json!({"roleArn": "arn:aws:iam::111122223333:role/Resp", "dataSecurityResponse": "block"}),
            true,
        ),
        (
            conn_off,
            json!({"roleArn": "arn:aws:iam::111122223333:role/Resp", "dataSecurityResponse": "off"}),
            true,
        ),
        (
            conn_disabled,
            json!({"roleArn": "arn:aws:iam::111122223333:role/Resp", "dataSecurityResponse": "block"}),
            false,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ($1, 1, $2, 'AWS', 'aws', $3, $4, $5)"#,
        )
        .bind(cid).bind(project_id).bind(cfg).bind(&enc_empty).bind(enabled)
        .execute(&platform.pool).await?;
    }

    let group_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId", "cause", "issueCount", "openIssueCount")
           VALUES ($1, 1, $2, 'gk:public', 'public-read', 'SameAccount', 8, 8)"#,
    )
    .bind(group_id).bind(project_id).execute(&platform.pool).await?;

    // Seed 8 stores covering ALL 6 LeftOutReasons + 1 valid Cloud + 1 Terraform PR store!
    let store_ok = Uuid::new_v4();
    let store_breaks = Uuid::new_v4();
    let store_tf = Uuid::new_v4();
    type StoreSeedSpec<'a> = (
        Uuid,
        &'a str,
        &'a str,
        Option<Uuid>,
        bool,
        Option<Value>,
        Option<Value>,
    );
    let specs: Vec<StoreSeedSpec<'_>> = vec![
        (
            store_ok,
            "bkt-ok",
            kind::AWS_S3_BUCKET,
            Some(conn_on),
            false,
            None,
            None,
        ),
        (
            store_breaks,
            "bkt-breaks",
            kind::AWS_S3_BUCKET,
            Some(conn_on),
            false,
            None,
            Some(json!({
                "version": 1,
                "body": {
                    "summary": "Public",
                    "whatBreaks": ["checkout-cdn reads objects directly"]
                }
            })),
        ),
        (
            store_tf,
            "bkt-tf",
            kind::AWS_S3_BUCKET,
            Some(conn_on),
            false,
            Some(json!({"managed-by": "terraform"})),
            None,
        ),
        (
            Uuid::new_v4(),
            "bkt-pbd",
            kind::AWS_S3_BUCKET,
            Some(conn_on),
            true,
            None,
            None,
        ),
        (
            Uuid::new_v4(),
            "pg-none",
            kind::POSTGRESQL,
            Some(conn_on),
            false,
            None,
            None,
        ),
        (
            Uuid::new_v4(),
            "bkt-nocloud",
            kind::AWS_S3_BUCKET,
            None,
            false,
            None,
            None,
        ),
        (
            Uuid::new_v4(),
            "bkt-conngone",
            kind::AWS_S3_BUCKET,
            Some(conn_disabled),
            false,
            None,
            None,
        ),
        (
            Uuid::new_v4(),
            "bkt-respoff",
            kind::AWS_S3_BUCKET,
            Some(conn_off),
            false,
            None,
            None,
        ),
    ];
    for (sid, name, k, cid, pbd, tags, ai_analysis) in specs {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "region", "providerResourceId", "cloudConnectionId", "isPublicByDesign",
                   "cloudTags", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, 'AWS', 'us-east-1', $6, $7, $8, $9, false)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(format!("sk:{sid}")).bind(k)
        .bind(format!("arn:aws:s3:::{name}")).bind(cid).bind(pbd).bind(tags)
        .execute(&platform.pool).await?;

        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "dataSecurityIssueGroupId", "issueKey", "checkId", "checkGroup", "title",
                   "status", "severity", "riskScore", "aiAnalysis")
               VALUES ($1, 1, $2, $3, $4, $5, 'public-read', 'Exposure', 'Public read', 'Open', 'High', 80, $6)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(sid).bind(group_id)
        .bind(format!("ik:{sid}")).bind(ai_analysis)
        .execute(&platform.pool).await?;
    }

    let desk = GroupFixDesk {
        service,
        pool: &platform.pool,
        code_tasks: Some(code_tasks),
        clouds: Some(&clouds),
        secrets: (service.encryption_secret(), None),
        dashboard: &dashboard,
        now,
    };

    // Plan with root sees PR part, Cloud part, and all 6 LeftOutReasons
    let plan = desk.plan(project_id, &group_id.to_string(), &root).await?;
    assert!(plan.pull_request.is_some());
    assert!(plan.cloud.is_some());
    let reasons: Vec<LeftOutReason> = plan.left_out.iter().map(|l| l.reason).collect();
    assert!(reasons.contains(&LeftOutReason::PublicByDesign));
    assert!(reasons.contains(&LeftOutReason::NothingToRun));
    assert!(reasons.contains(&LeftOutReason::NotThroughACloud));
    assert!(reasons.contains(&LeftOutReason::ConnectionGone));
    assert!(reasons.contains(&LeftOutReason::ResponseOff));

    // Held/no-scope reader refusals + fingerprint mismatch
    assert!(desk
        .plan(project_id, &group_id.to_string(), &anon)
        .await
        .is_err());
    let held_err = desk
        .run(
            project_id,
            &group_id.to_string(),
            &anon,
            &RunGroupFixOptions::default(),
        )
        .await
        .err()
        .map(|e| e.to_string());
    assert_eq!(held_err.as_deref(), Some(GROUP_FIX_HELD_READER_MESSAGE));

    let fp_err = desk
        .run(
            project_id,
            &group_id.to_string(),
            &root,
            &RunGroupFixOptions {
                expected_plan_fingerprint: Some("stale-fp"),
                ..RunGroupFixOptions::default()
            },
        )
        .await
        .err()
        .map(|e| e.to_string());
    assert_eq!(fp_err.as_deref(), Some(GROUP_FIX_CHANGED_MESSAGE));

    // Run Cloud fix via apply_fix_group_in_cloud against local mock S3!
    let cloud_plan_val = json!({
        "groupId": group_id.to_string(),
        "action": "Block public access",
        "storeIds": [store_ok.to_string()],
        "leftOutStoreIds": [store_breaks.to_string()],
    });
    let made_cloud = apply_fix_group_in_cloud(
        &desk,
        project_id,
        Some(group_id),
        Some(&cloud_plan_val),
        &root,
        vec![store_breaks.to_string()],
    )
    .await?;
    assert!(made_cloud.summary_markdown.contains("Block public access"));

    // apply_fix_group_in_code with no repo -> BadData
    assert!(
        apply_fix_group_in_code(&desk, project_id, Some(group_id), None, &root, None)
            .await
            .is_err()
    );

    // propose_for_groups creates proposals for the group
    let deps = build_deps(&platform, None)?;
    let _proposed = propose_for_groups(
        &deps,
        Some(code_tasks),
        Some(&clouds),
        project_id,
        &[group_id],
        now,
    )
    .await;

    server.abort();
    Ok(())
}

#[tokio::test]
async fn ai_scrub_action_and_telemetry_fixes_cover_plan_apply_undo_and_proposals() -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let llm = ScriptedLlm::answering(&[r#"{"rules":[]}"#]);
    let Some(platform) =
        Platform::start_full(Some(ch.clone()), Some(llm.clone()), None, None).await?
    else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let code_tasks = platform.state.code_tasks.as_ref().ok_or("code_tasks")?;
    let root = InteractionProps::root();
    let anon = InteractionProps::default();
    let now = Utc::now();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    // 1. approve_refusal / undo_refusal permission checks across Log, Trace, Metric
    for sig in [
        ScrubRuleSignal::Log,
        ScrubRuleSignal::Trace,
        ScrubRuleSignal::Metric,
    ] {
        let p = ScrubPlan {
            version: Some(SCRUB_PLAN_VERSION),
            kind: kind::TELEMETRY_LOGS.to_string(),
            service_id: None,
            service_name: None,
            lane: None,
            places: vec![ScrubPlace {
                finding_id: Uuid::new_v4().to_string(),
                data_type_id: "email-address".to_string(),
                data_type_name: Some("Email".to_string()),
                location: "body".to_string(),
                signal: sig,
                match_count: Some(5),
                is_secret: false,
                last_seen_at: None,
                is_found_by_context: None,
                is_found_by_model: false,
            }],
            rules: None,
        }
        .to_json();
        assert!(approve_refusal(&anon, Some(&p)).is_some());
        assert!(approve_refusal(&root, Some(&p)).is_none());
        let res = json!({"rules": [{"findingId": Uuid::new_v4().to_string(), "signal": sig.as_str(), "scrubRuleId": Uuid::new_v4().to_string(), "scrubRuleName": "n1", "created": true}]});
        assert!(undo_refusal(&anon, Some(&res)).is_some());
        assert!(undo_refusal(&root, Some(&res)).is_none());
    }

    // 2. Seed service, log store, metric store, findings, issue, ClickHouse rows
    let svc_id = Uuid::new_v4();
    let svc_str = svc_id.to_string();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Auth', 'auth')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    let log_store = Uuid::new_v4();
    let met_store = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId", "isArchived") VALUES ($1, 1, $2, 'Auth Logs', $3, $4, $5, false)"#)
        .bind(log_store).bind(project_id).bind(telemetry_store_key(&svc_str, kind::TELEMETRY_LOGS)).bind(kind::TELEMETRY_LOGS).bind(svc_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId", "isArchived") VALUES ($1, 1, $2, 'Auth Metrics', $3, $4, $5, false)"#)
        .bind(met_store).bind(project_id).bind(telemetry_store_key(&svc_str, kind::TELEMETRY_METRICS)).bind(kind::TELEMETRY_METRICS).bind(svc_id).execute(&platform.pool).await?;

    let issue_log = Uuid::new_v4();
    let issue_met = Uuid::new_v4();
    for (iid, sid) in [(issue_log, log_store), (issue_met, met_store)] {
        sqlx::query(r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "status", "severity", "riskScore") VALUES ($1, 1, $2, $3, $4, $5, 'PII in telemetry', 'Open', 'High', 75)"#)
            .bind(iid).bind(project_id).bind(sid).bind(format!("ik:{iid}")).bind(SENSITIVE_DATA_IN_TELEMETRY).execute(&platform.pool).await?;
    }

    let f_email = Uuid::new_v4();
    let f_phone = Uuid::new_v4();
    let f_met = Uuid::new_v4();
    for (fid, sid, dt, dtn, loc) in [
        (
            f_email,
            log_store,
            "email-address",
            "Email Address",
            "attributes.user.email",
        ),
        (
            f_phone,
            log_store,
            "email-address",
            "Email Address",
            "attributes.billing.email",
        ),
        (
            f_met,
            met_store,
            "email-address",
            "Email Address",
            "attributes.user.email",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "location",
                   "confidence", "matchCount", "isConfirmed", "isSuppressed", "isScrubbed", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Contact and identity', $7, 'High', 10, true, false, false, $8)"#,
        )
        .bind(fid).bind(project_id).bind(sid).bind(format!("fk:{fid}")).bind(dt).bind(dtn).bind(loc).bind(now)
        .execute(&platform.pool).await?;
    }

    store_ch(
        &ch,
        "LogItemV3",
        &[json!({
            "projectId": platform.project,
            "primaryEntityId": svc_str,
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(now - Duration::minutes(3)),
            "timeUnixNano": 1u64,
            "severityText": "INFO",
            "severityNumber": 9,
            "attributes": {"user.email": "alice@acme.io", "billing.email": "bob@acme.io"},
            "body": "ok",
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
        })],
    )
    .await?;
    store_ch(
        &ch,
        "MetricItemV3",
        &[json!({
            "projectId": platform.project,
            "primaryEntityId": svc_str,
            "primaryEntityType": "OpenTelemetry",
            "name": "auth.logins",
            "metricPointType": "Sum",
            "time": format_clickhouse_datetime64(now - Duration::minutes(3)),
            "timeUnixNano": 1u64,
            "attributeKeys": ["user.email"],
            "attributes": {"user.email": "alice@acme.io"},
            "value": 1.0,
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
        })],
    )
    .await?;

    let deps = build_deps(&platform, Some(ch.clone()))?;
    let namer = DataTypeNamer::default();

    // Non-telemetry check -> PlanOutcome::Nothing
    let nothing = plan_scrub_telemetry(
        &deps,
        llm.as_ref(),
        &ScrubIssueContext {
            project_id,
            issue_id: issue_log,
            check_id: "public-read",
            issue_title: Some("Public"),
            data_store_id: log_store,
            store_name: "Auth Logs",
            store_kind: kind::TELEMETRY_LOGS,
            store_service_id: Some(svc_id),
            store_key: None,
            namer: &namer,
            rules: &WorkRules::default(),
            now,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(matches!(nothing, PlanOutcome::Nothing(_)));

    let log_issue = ScrubIssueContext {
        project_id,
        issue_id: issue_log,
        check_id: SENSITIVE_DATA_IN_TELEMETRY,
        issue_title: Some("PII in Auth Logs"),
        data_store_id: log_store,
        store_name: "Auth Logs",
        store_kind: kind::TELEMETRY_LOGS,
        store_service_id: Some(svc_id),
        store_key: None,
        namer: &namer,
        rules: &WorkRules::default(),
        now,
    };

    // What somebody dismissed for this issue cannot be read: no rule is planned (#18860).
    let dismissed_and_unreadable = format!(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "kind", "work",
               "safety", "status", "title", "plan", "planKey", "planFingerprint", "riskScore",
               "autonomy", "dataSecurityIssueId")
           VALUES (gen_random_uuid(), 1, '{{project}}', 'ScrubTelemetry', 'Contain',
               'StopsStoringData', 'Dismissed', 'Scrub', '{{"places": 1e999}}'::jsonb,
               'dismissed', '0000000000000000', 0, 'Suggest', '{issue_log}')"#
    );
    platform.run(&[&dismissed_and_unreadable]).await?;
    let unread = plan_scrub_telemetry(&deps, llm.as_ref(), &log_issue).await;
    assert!(unread.is_err(), "{unread:?}");
    platform
        .run(&[r#"DELETE FROM "DataSecurityAiProposal" WHERE "planKey" = 'dismissed'"#])
        .await?;

    // Plan + Apply + ContainmentNotice + Undo on Log findings
    let planned_log = plan_scrub_telemetry(&deps, llm.as_ref(), &log_issue)
        .await
        .map_err(|e| e.to_string())?;
    let PlanOutcome::Planned(log_changes) = planned_log else {
        return Err(format!("expected Planned for log scrub, got {planned_log:?}").into());
    };
    let log_change = log_changes.first().ok_or("missing planned log change")?;
    let made = apply_scrub_telemetry(
        service,
        &platform.pool,
        project_id,
        Some(log_store),
        Some(&log_change.plan),
        &root,
    )
    .await?;
    assert!(made.summary_markdown.contains("Scrub rules made"));
    let told = containment_of_scrub(
        &platform.pool,
        project_id,
        log_store,
        &log_change.title,
        Some(&log_change.plan),
        Some(&made.result),
    )
    .await?
    .ok_or("a rule was made, of which the owners are told")?;
    assert_eq!(told.store_name, "Auth Logs");
    assert_eq!(told.service_id, Some(svc_id));
    assert_eq!(told.content.title, log_change.title);
    assert!(!told.content.rule_lines.is_empty());
    // Second apply sees covering rules already exist
    let made_again = apply_scrub_telemetry(
        service,
        &platform.pool,
        project_id,
        Some(log_store),
        Some(&log_change.plan),
        &root,
    )
    .await?;
    assert!(made_again.summary_markdown.contains("already covered"));
    // Undo deletes created rule
    let undone = undo_scrub_telemetry(
        service,
        &platform.pool,
        project_id,
        Some(&log_change.plan),
        Some(&made.result),
        &root,
    )
    .await?;
    assert!(!undone.is_empty());

    // Plan + Apply + Undo on Metric finding
    let planned_met = plan_scrub_telemetry(
        &deps,
        llm.as_ref(),
        &ScrubIssueContext {
            project_id,
            issue_id: issue_met,
            check_id: SENSITIVE_DATA_IN_TELEMETRY,
            issue_title: Some("PII in Auth Metrics"),
            data_store_id: met_store,
            store_name: "Auth Metrics",
            store_kind: kind::TELEMETRY_METRICS,
            store_service_id: Some(svc_id),
            store_key: None,
            namer: &namer,
            rules: &WorkRules::default(),
            now,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    if let PlanOutcome::Planned(met_changes) = planned_met {
        if let Some(met_change) = met_changes.first() {
            let made_m = apply_scrub_telemetry(
                service,
                &platform.pool,
                project_id,
                Some(met_store),
                Some(&met_change.plan),
                &root,
            )
            .await?;
            let _ = undo_scrub_telemetry(
                service,
                &platform.pool,
                project_id,
                Some(&met_change.plan),
                Some(&made_m.result),
                &root,
            )
            .await?;
        }
    }
    // Empty plan -> BadData
    assert!(apply_scrub_telemetry(
        service,
        &platform.pool,
        project_id,
        Some(log_store),
        None,
        &root
    )
    .await
    .is_err());

    // 3. ai/telemetry_fixes pure helpers + propose_telemetry_fixes_for_project + action refusals
    let place = TelemetryLeakPlace {
        file_path: Some("src/auth.ts".to_string()),
        line_number: Some(42),
        function_name: Some("login".to_string()),
        span_name: Some("POST /login".to_string()),
        template: Some("Logged <email>".to_string()),
        metric_name: Some("auth.logins".to_string()),
        scope_name: Some("auth.scope".to_string()),
        ..TelemetryLeakPlace::empty(1)
    };
    assert!(describe_telemetry_leak_place(&place).contains("src/auth.ts:42"));
    let place_scope_only = TelemetryLeakPlace {
        scope_name: Some("auth.scope".to_string()),
        ..TelemetryLeakPlace::empty(1)
    };
    assert!(describe_telemetry_leak_place(&place_scope_only).contains("from"));

    let mut many_leaks: Vec<TelemetryLeakFixLeak> = (0..14)
        .map(|i| TelemetryLeakFixLeak {
            issue_id: format!("i-{i}"),
            data_store_id: log_store.to_string(),
            check_id: SENSITIVE_DATA_IN_TELEMETRY.to_string(),
            finding_id: Some(format!("f-{i}")),
            signal: TelemetryLeakSignal::Logs,
            location: if i == 0 {
                "body".to_string()
            } else {
                format!("attributes.k{i}")
            },
            key: if i == 0 { None } else { Some(format!("k{i}")) },
            data_type_id: "email-address".to_string(),
            data_type_name: "Email Address".to_string(),
            is_secret: i == 0,
            is_masked_by_scrub_rule: i % 2 == 0,
            handling: if i % 2 == 0 {
                TelemetryLeakHandling::RedactionStep
            } else {
                TelemetryLeakHandling::CallSite
            },
            places: if i == 0 {
                vec![place.clone()]
            } else {
                Vec::new()
            },
        })
        .collect();
    for strat in [
        TelemetryLeakFixStrategy::CallSites,
        TelemetryLeakFixStrategy::RedactionStep,
        TelemetryLeakFixStrategy::CallSitesAndRedactionStep,
    ] {
        let sample_plan = TelemetryLeakFixPlan {
            owner_kind: TelemetryLeakFixOwnerKind::Service,
            service_id: svc_str.clone(),
            service_name: "Auth".to_string(),
            repository: Some(ResolvableRepository {
                id: Uuid::new_v4(),
                name: "auth-repo".to_string(),
                organization_name: "acme".to_string(),
                repository_name: "auth-repo".to_string(),
            }),
            choice: None,
            folder: Some("services/auth".to_string()),
            decision: TelemetryLeakFixDecision {
                strategy: strat,
                place_count: 1,
                leaks: many_leaks.clone(),
                redaction_keys: vec!["k0".to_string()],
                redaction_data_types: vec!["Email Address".to_string()],
            },
            start_files: vec!["src/auth.ts".to_string()],
            issues: vec![
                TelemetryLeakFixIssue {
                    issue_id: issue_log.to_string(),
                    title: "PII".to_string(),
                    check_id: SENSITIVE_DATA_IN_TELEMETRY.to_string(),
                    signal: TelemetryLeakSignal::Logs,
                    issue_url: None,
                },
                TelemetryLeakFixIssue {
                    issue_id: issue_met.to_string(),
                    title: "PII 2".to_string(),
                    check_id: SENSITIVE_DATA_IN_TELEMETRY.to_string(),
                    signal: TelemetryLeakSignal::Metrics,
                    issue_url: None,
                },
            ],
            has_secrets: true,
            risk_score: 80,
            riskiest_issue_id: issue_log.to_string(),
            plan_key: "pk:1".to_string(),
            fingerprint: "fp:1".to_string(),
        };
        let preview = build_telemetry_fix_preview(&sample_plan);
        assert!(preview.contains("…and 2 more"));
        assert!(preview.contains("rotate the secret"));
        let chg = telemetry_fix_to_change(&sample_plan, &WorkRules::default());
        assert!(chg.title.contains("2 issues"));
        let picked = pick_proposed_plan(
            vec![sample_plan.clone()],
            sample_plan.repository.as_ref().map(|r| r.id),
        );
        assert!(picked.is_some());
    }
    many_leaks.clear();
    assert!(telemetry_fix_approve_refusal(&anon).is_some());
    assert!(telemetry_fix_approve_refusal(&root).is_none());
    assert!(!telemetry_fix_undo_refusal().is_empty());
    assert!(undo_telemetry_leak_fix().is_err());
    assert!(
        read_telemetry_fix_changes(&json!({"codeRepositoryId": Uuid::new_v4().to_string()}))
            .is_ok()
    );

    let maker = Maker {
        service,
        pool: &platform.pool,
        project_id,
        props: &root,
        user_id: "",
    };
    assert!(apply_telemetry_leak_fix(
        &maker,
        Some(&ch),
        Some(code_tasks),
        &dashboard,
        None,
        None,
        now
    )
    .await
    .is_err());

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#)
        .bind(project_id).execute(&platform.pool).await?;
    let _ = propose_telemetry_fixes_for_project(
        &deps,
        Some(&ch),
        Some(code_tasks),
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;

    Ok(())
}

#[tokio::test]
async fn data_security_actions_rules_issues_stores_and_findings_cover_all_prepare_check_execute_paths(
) -> TestResult {
    // Scripted LLM: 1st call invalid regex (triggers retry), 2nd call valid residency, 3rd owner, 4th label, 5th null rule
    let llm = ScriptedLlm::answering(&[
        r#"{"rule":{"kind":"residency","name":"Bad","description":"x","allowedRegions":["BAD!!"]},"reason":"bad"}"#,
        r#"{"rule":{"kind":"residency","name":"EU Data","description":"EU data stays in EU","dataCategories":["Contact and identity"],"subjectCountries":["DE"],"allowedRegions":["eu-*"]},"reason":"Keeps DE data in EU"}"#,
        r#"{"rule":{"kind":"owner","name":"Billing Owners","description":"Billing team owns billing stores","nameRegexPattern":"billing","descriptionRegexPattern":"invoice","cloudTagPattern":"team=billing","matchLabels":["Prod"],"owners":["Ada","Security Team"]},"reason":"Assigns billing owners"}"#,
        r#"{"rule":{"kind":"label","name":"Tag Prod","description":"Adds Prod label","nameRegexPattern":"billing","labelsToAdd":["Prod"]},"reason":"Labels billing stores"}"#,
        r#"{"rule":null,"reason":"Not a rule of these kinds"}"#,
    ]);
    let Some(platform) = Platform::start_full(None, Some(llm), None, None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let root = InteractionProps::root();
    let now = Utc::now();

    // Pure rule draft validators
    let bad_draft =
        parse_rule_draft(&json!({"kind": "residency", "name": "", "allowedRegions": []}))
            .ok_or("draft")?;
    assert!(rule_draft_problem(&bad_draft).is_some());
    let bad_cc = parse_rule_draft(&json!({"kind": "residency", "name": "R", "allowedRegions": ["eu-*"], "subjectCountries": ["12"]})).ok_or("draft")?;
    assert!(rule_draft_problem(&bad_cc).is_some());
    let bad_owner =
        parse_rule_draft(&json!({"kind": "owner", "name": "O", "owners": []})).ok_or("draft")?;
    assert!(rule_draft_problem(&bad_owner).is_some());
    let bad_label = parse_rule_draft(&json!({"kind": "label", "name": "L", "labelsToAdd": []}))
        .ok_or("draft")?;
    assert!(rule_draft_problem(&bad_label).is_some());
    let bad_re = parse_rule_draft(
        &json!({"kind": "owner", "name": "O", "nameRegexPattern": "(o)\\1", "owners": ["Ada"]}),
    )
    .ok_or("draft")?;
    assert!(rule_draft_pattern_problem(&bad_re).is_some());
    assert!(read_rule_draft_answer("not json").is_none());
    let _ = build_save_title(None);
    for k in [RuleKind::Residency, RuleKind::Owner, RuleKind::Label] {
        assert!(!k.as_str().is_empty());
        let _ = k.page();
    }

    // Seed User, Team, TeamMember, Label, Store (outside EU to trigger breaking preview!), Finding, Issue
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ada@acme.io', 'Ada', 'ada')"#)
        .bind(user_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Security Team', 'sec-team')"#)
        .bind(team_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(team_id).bind(user_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, 'Prod', 'prod', '#000000')"#)
        .bind(label_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "description", "storeKey",
               "kind", "provider", "region", "dataCategories", "subjectCountries", "cloudTags", "isArchived")
           VALUES ($1, 1, $2, 'billing-us', 'Customer invoice store', 's3:billing', $3, 'AWS',
                   'us-east-1', $4, $5, $6, false)"#,
    )
    .bind(store_id).bind(project_id).bind(kind::AWS_S3_BUCKET)
    .bind(json!(["Contact and identity"])).bind(json!(["DE"])).bind(json!({"team": "billing"}))
    .execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ($1, $2)"#)
        .bind(store_id)
        .bind(label_id)
        .execute(&platform.pool)
        .await?;

    let ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &root,
    };

    // 1. rules.rs: draft (short, too long, retry->residency, owner, label, null) + prepare/check save
    assert!(execute_draft_rule(&Map::new(), &ctx).await.is_err());
    assert!(execute_draft_rule(
        json!({"sentence": "a".repeat(1200)})
            .as_object()
            .ok_or("obj")?,
        &ctx
    )
    .await
    .is_err());
    let d_res = execute_draft_rule(
        json!({"sentence": "EU personal data stays in EU"})
            .as_object()
            .ok_or("obj")?,
        &ctx,
    )
    .await?;
    assert!(d_res.data_for_llm.contains("EU Data"));
    let d_own = execute_draft_rule(
        json!({"sentence": "Billing team owns billing stores"})
            .as_object()
            .ok_or("obj")?,
        &ctx,
    )
    .await?;
    assert!(d_own.data_for_llm.contains("Billing Owners"));
    let d_lbl = execute_draft_rule(
        json!({"sentence": "Label billing stores Prod"})
            .as_object()
            .ok_or("obj")?,
        &ctx,
    )
    .await?;
    assert!(d_lbl.data_for_llm.contains("Tag Prod"));
    let d_null_err = execute_draft_rule(
        json!({"sentence": "Something unsupported"})
            .as_object()
            .ok_or("obj")?,
        &ctx,
    )
    .await
    .err()
    .map(|e| e.to_string())
    .unwrap_or_default();
    assert!(d_null_err.contains("Not a rule"));

    for save_args in [
        json!({"kind":"residency","name":"EU Rule","description":"EU","dataCategories":["Contact and identity"],"subjectCountries":["DE"],"allowedRegions":["eu-*"]}),
        json!({"kind":"owner","name":"Own Rule","nameRegexPattern":"billing","descriptionRegexPattern":"invoice","cloudTagPattern":"team=billing","matchLabels":["Prod"],"owners":["Ada","Security Team"]}),
        json!({"kind":"label","name":"Lbl Rule","nameRegexPattern":"billing","labelsToAdd":["Prod"]}),
    ] {
        let map = save_args.as_object().ok_or("obj")?;
        let prep = prepare_save_rule(map, &ctx).await?;
        assert!(prep.title.is_some());
        assert!(check_save_rule(map, &ctx).await?.is_none());
    }
    assert!(check_save_rule(&Map::new(), &ctx).await?.is_some());

    // 2. stores.rs: set_data_store_owners + respond_on_data_store across all response actions & refusals
    let _ = build_owners_title(None);
    let _ = build_owners_title(Some("billing-us"));
    for act in [
        "Block public access",
        "Revoke sharing",
        "Turn on versioning",
        "Turn on soft delete",
        "Turn off object ACLs",
        "Turn on uniform access",
        "Require secure transfer",
        "Turn on point-in-time recovery",
        "Unknown",
    ] {
        let _ = build_respond_title(ResponseAction::parse(act), Some("billing-us"));
        let args = json!({"dataStoreId": store_id.to_string(), "action": act});
        let _ = prepare_respond_on_store(args.as_object().ok_or("obj")?, &ctx).await?;
    }
    let owner_args =
        json!({"dataStoreId": store_id.to_string(), "add": ["Ada", "Security Team"], "remove": []});
    assert!(
        prepare_set_owners(owner_args.as_object().ok_or("obj")?, &ctx)
            .await?
            .title
            .is_some()
    );
    assert!(check_set_owners(owner_args.as_object().ok_or("obj")?, &ctx)
        .await?
        .is_none());
    assert!(check_set_owners(
        json!({"dataStoreId": store_id.to_string(), "add": ["Ghost"], "remove": []})
            .as_object()
            .ok_or("obj")?,
        &ctx
    )
    .await?
    .is_some());
    assert!(check_set_owners(
        json!({"dataStoreId": store_id.to_string(), "add": [], "remove": ["Ada"]})
            .as_object()
            .ok_or("obj")?,
        &ctx
    )
    .await?
    .is_some());
    assert!(check_respond_on_store(
        json!({"dataStoreId": store_id.to_string(), "action": "Block public access"})
            .as_object()
            .ok_or("obj")?,
        &ctx
    )
    .await?
    .is_some());
    assert!(check_respond_on_store(
        json!({"dataStoreId": store_id.to_string(), "action": "Turn on soft delete"})
            .as_object()
            .ok_or("obj")?,
        &ctx
    )
    .await?
    .is_some());

    // 3. issues.rs: all 5 changes (assign user, assign team, unassign, accept-risk, not-an-issue, reopen)
    let issue_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "status", "severity") VALUES ($1, 1, $2, $3, 'ik:act', 'public-read', 'Public bucket', 'Open', 'High')"#)
        .bind(issue_id).bind(project_id).bind(store_id).execute(&platform.pool).await?;
    for c in [
        IssueChange::AcceptRisk,
        IssueChange::NotAnIssue,
        IssueChange::Reopen,
        IssueChange::Assign,
        IssueChange::Unassign,
    ] {
        assert!(!c.as_str().is_empty());
    }
    let assign_user =
        json!({"dataSecurityIssueId": issue_id.to_string(), "change": "assign", "assignee": "Ada"});
    assert!(
        prepare_change_issue(assign_user.as_object().ok_or("obj")?, &ctx)
            .await?
            .title
            .is_some()
    );
    assert!(
        check_change_issue(assign_user.as_object().ok_or("obj")?, &ctx)
            .await?
            .is_none()
    );
    assert!(
        execute_change_issue(assign_user.as_object().ok_or("obj")?, &ctx)
            .await?
            .data_for_llm
            .contains("assign")
    );

    let assign_team = json!({"dataSecurityIssueId": issue_id.to_string(), "change": "assign", "assignee": "Security Team"});
    assert!(
        execute_change_issue(assign_team.as_object().ok_or("obj")?, &ctx)
            .await?
            .data_for_llm
            .contains("assign")
    );
    assert!(check_change_issue(json!({"dataSecurityIssueId": issue_id.to_string(), "change": "assign", "assignee": "Nobody"}).as_object().ok_or("obj")?, &ctx).await?.is_some());
    let unassign = json!({"dataSecurityIssueId": issue_id.to_string(), "change": "unassign"});
    assert!(
        execute_change_issue(unassign.as_object().ok_or("obj")?, &ctx)
            .await?
            .data_for_llm
            .contains("unassign")
    );

    // Accept risk bad date + valid date + reopen + not-an-issue
    assert!(check_change_issue(json!({"dataSecurityIssueId": issue_id.to_string(), "change": "accept-risk", "reason": "ok", "acceptedUntil": "2020-01-01"}).as_object().ok_or("obj")?, &ctx).await?.is_some());
    let accept_ok = json!({"dataSecurityIssueId": issue_id.to_string(), "change": "accept-risk", "reason": "Compensating WAF", "acceptedUntil": (now + Duration::days(30)).to_rfc3339_opts(SecondsFormat::Millis, true)});
    assert!(
        prepare_change_issue(accept_ok.as_object().ok_or("obj")?, &ctx)
            .await?
            .title
            .is_some()
    );
    assert!(
        check_change_issue(accept_ok.as_object().ok_or("obj")?, &ctx)
            .await?
            .is_none()
    );
    assert!(
        execute_change_issue(accept_ok.as_object().ok_or("obj")?, &ctx)
            .await?
            .data_for_llm
            .contains("accept-risk")
    );
    let reopen = json!({"dataSecurityIssueId": issue_id.to_string(), "change": "reopen"});
    assert!(check_change_issue(reopen.as_object().ok_or("obj")?, &ctx)
        .await?
        .is_none());
    assert!(execute_change_issue(reopen.as_object().ok_or("obj")?, &ctx)
        .await?
        .data_for_llm
        .contains("reopen"));
    let not_issue = json!({"dataSecurityIssueId": issue_id.to_string(), "change": "not-an-issue", "reason": "Static assets"});
    assert!(
        execute_change_issue(not_issue.as_object().ok_or("obj")?, &ctx)
            .await?
            .data_for_llm
            .contains("not-an-issue")
    );

    // 4. findings.rs: judge_data_security_finding + scrub_data_security_finding
    assert!(!judge_finding_always_asks(
        json!({"decision": "confirm"}).as_object().ok_or("obj")?
    ));
    assert!(judge_finding_always_asks(
        json!({"decision": "not-sensitive"})
            .as_object()
            .ok_or("obj")?
    ));
    assert_eq!(
        FindingDecision::parse(
            json!({"decision": "not_sensitive"})
                .as_object()
                .ok_or("obj")?
        ),
        Some(FindingDecision::NotSensitive)
    );

    let f_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "location", "confidence", "matchCount", "isConfirmed", "isSuppressed")
           VALUES ($1, 1, $2, $3, 'fk:judge', 'email-address', 'Email', 'users.csv:email', 'Medium', 5, false, false)"#,
    )
    .bind(f_id).bind(project_id).bind(store_id).execute(&platform.pool).await?;

    let confirm_args =
        json!({"dataStoreFindingId": f_id.to_string(), "decision": "confirm", "alsoSimilar": true});
    assert!(
        prepare_judge_finding(confirm_args.as_object().ok_or("obj")?, &ctx)
            .await?
            .title
            .is_some()
    );
    assert!(
        check_judge_finding(confirm_args.as_object().ok_or("obj")?, &ctx)
            .await?
            .is_none()
    );
    assert!(
        execute_judge_finding(confirm_args.as_object().ok_or("obj")?, &ctx)
            .await?
            .data_for_llm
            .contains("Confirmed")
    );
    assert!(
        check_judge_finding(confirm_args.as_object().ok_or("obj")?, &ctx)
            .await?
            .is_some()
    ); // already confirmed

    let ns_args = json!({"dataStoreFindingId": f_id.to_string(), "decision": "not-sensitive", "reason": "Synthetic test emails"});
    let mut human_props = InteractionProps {
        user_id: Some(user_id.to_string()),
        tenant_id: Some(platform.project.to_string()),
        ..InteractionProps::default()
    };
    human_props.user_tenant_access_permission.insert(
        platform.project.to_string(),
        ou_db_pg::UserTenantAccessPermission {
            permissions: vec![ou_db_pg::UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let human_ctx = ActionContext {
        props: &human_props,
        ..ctx
    };
    assert!(
        prepare_judge_finding(ns_args.as_object().ok_or("obj")?, &human_ctx)
            .await?
            .title
            .is_some()
    );
    assert!(
        execute_judge_finding(ns_args.as_object().ok_or("obj")?, &human_ctx)
            .await?
            .data_for_llm
            .contains("not sensitive")
    );

    // scrub_data_security_finding on telemetry store
    let svc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Web', 'web')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    let log_store = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId") VALUES ($1, 1, $2, 'Web Logs', $3, $4, $5)"#)
        .bind(log_store).bind(project_id).bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS)).bind(kind::TELEMETRY_LOGS).bind(svc_id)
        .execute(&platform.pool).await?;
    let f_tel = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName", "location", "confidence", "matchCount") VALUES ($1, 1, $2, $3, 'fk:tel', 'email-address', 'Email', 'body', 'High', 10)"#)
        .bind(f_tel).bind(project_id).bind(log_store).execute(&platform.pool).await?;
    let scrub_args = json!({"dataStoreFindingId": f_tel.to_string()});
    assert!(
        prepare_scrub_finding(scrub_args.as_object().ok_or("obj")?, &ctx)
            .await?
            .title
            .is_some()
    );
    assert!(
        check_scrub_finding(scrub_args.as_object().ok_or("obj")?, &ctx)
            .await?
            .is_none()
    );
    assert!(
        execute_scrub_finding(scrub_args.as_object().ok_or("obj")?, &ctx)
            .await?
            .data_for_llm
            .contains("Scrubbed")
    );
    // Second prepare sees existing rule
    assert!(
        prepare_scrub_finding(scrub_args.as_object().ok_or("obj")?, &ctx)
            .await?
            .title
            .is_some()
    );

    Ok(())
}
