//! Live PostgreSQL + ClickHouse integration tests for `#16084`:
//! verifying real implementations of every replaced toolbox stub (`roll_back_change`,
//! `get_data_table_freshness`, `get_data_table_lineage`, `draft_data_security_rule`,
//! `search_docs`/`read_docs`/`find_dashboard_page`, `get_profile_hotspots`/`compare_profiles`/
//! `get_profile_function`, `search_security_events`/`security_event_summary`/
//! `security_entity_activity`, `baseline_anomaly`), all 14 newly-wired write tools, and
//! complete removal of the fake `"approval_required"` fallback.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::docs_tool_reads::{
    DocsPage, DocsSearchHit, DocsSection, DocsToolReader, DOCS_UNAVAILABLE_MESSAGE,
};
use ou_ai::store::pg::PgAiStore;
use ou_ai::telemetry_read_scope::TelemetryScope;
use ou_ai::toolbox::{
    ApproveDataSecurityProposalRequest, BranchCommitResult, ClickHouseQueryClient,
    CodeWriteBackend, CommitToBranchRequest, DataSecurityProposalBackend,
    DataSecurityProposalDecisionResult, DataStoreResponseBackend, DataStoreResponseRequest,
    DataStoreResponseResult, DismissDataSecurityProposalRequest, HttpClickHouseQueryClient,
    OpenPullRequestRequest, OpenedPullRequestResult, PgClickHouseToolExecutor, ToolCallerContext,
    TOOL_CREATES_NOT_WIRED_MESSAGE,
};
use ou_ai::usage::AiUsage;
use ou_ai::ObservabilityToolExecutor;
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::{
    DbError, HookContext, InteractionProps, ModelHooks, OnUpdate, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
    WriteSource,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

use crate::record_defaults::told;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the hooks of Workflow are told of whose change each update is, which its version history
/// keeps.
#[derive(Debug, Default)]
struct WhoseChange(Mutex<Vec<Option<WriteSource>>>);

#[async_trait]
impl ModelHooks for WhoseChange {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.0.lock().push(update_by.props.write_source);
        Ok(OnUpdate::new(update_by))
    }
}

fn args_map(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

fn props_with_perms(project_id: Uuid, user_id: Uuid, perms: &[&str]) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        user_tenant_access_permission: HashMap::from([(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    }
}

fn caller(project_id: Uuid, user_id: Option<Uuid>, allow_mutations: bool) -> ToolCallerContext {
    ToolCallerContext {
        project_id,
        user_id,
        ai_run_id: None,
        allow_mutations,
        shared_report_of: None,
    }
}

#[derive(Debug)]
struct StaticDocsReader;

#[async_trait]
impl DocsToolReader for StaticDocsReader {
    async fn search(&self, query: &str, language: &str, _limit: usize) -> Vec<DocsSearchHit> {
        if query.to_ascii_lowercase().contains("monitor") {
            vec![DocsSearchHit {
                page: "monitor/website-monitor".to_string(),
                title: "Website Monitor".to_string(),
                group: "Monitoring".to_string(),
                section: Some(DocsSection {
                    title: "Criteria".to_string(),
                    anchor: "criteria".to_string(),
                }),
                summary: "Monitor websites over HTTP and HTTPS.".to_string(),
                language: language.to_string(),
            }]
        } else {
            Vec::new()
        }
    }

    async fn read_page(&self, page: &str, language: &str) -> Option<DocsPage> {
        if page != "monitor/website-monitor" {
            return None;
        }
        Some(DocsPage {
            page: page.to_string(),
            title: "Website Monitor".to_string(),
            group: "Monitoring".to_string(),
            language: language.to_string(),
            sections: vec![
                DocsSection {
                    title: "Overview".to_string(),
                    anchor: "overview".to_string(),
                },
                DocsSection {
                    title: "Criteria".to_string(),
                    anchor: "criteria".to_string(),
                },
            ],
            markdown: "# Website Monitor\n\n## Overview\n\nChecks URL uptime.\n\n## Criteria\n\nConfigure status code rules.\n".to_string(),
        })
    }
}

#[derive(Debug)]
struct MockCodeWriter;

#[async_trait]
impl CodeWriteBackend for MockCodeWriter {
    async fn open_pull_request(
        &self,
        req: OpenPullRequestRequest,
    ) -> Result<OpenedPullRequestResult, String> {
        Ok(OpenedPullRequestResult {
            pull_request_number: 42,
            pull_request_url: format!(
                "https://github.com/{}/{}/pull/42",
                req.organization_name, req.repository_name
            ),
            branch_name: "oneuptime-ai/fix-42".to_string(),
            commit_sha: "abc123def456".to_string(),
        })
    }

    async fn commit_to_branch(
        &self,
        req: CommitToBranchRequest,
    ) -> Result<BranchCommitResult, String> {
        Ok(BranchCommitResult {
            branch_name: req.branch_name,
            commit_sha: "deadbeef0001".to_string(),
            commit_url: Some(format!(
                "https://github.com/{}/{}/commit/deadbeef0001",
                req.organization_name, req.repository_name
            )),
        })
    }
}

#[derive(Debug)]
struct MockDataSecurityProposalBackend;

#[async_trait]
impl DataSecurityProposalBackend for MockDataSecurityProposalBackend {
    async fn approve_proposal(
        &self,
        request: ApproveDataSecurityProposalRequest,
    ) -> Result<DataSecurityProposalDecisionResult, String> {
        Ok(DataSecurityProposalDecisionResult {
            proposal_id: request.proposal_id,
            status: "Applied".to_string(),
            waits_for_second_approval: false,
        })
    }

    async fn dismiss_proposal(
        &self,
        request: DismissDataSecurityProposalRequest,
    ) -> Result<DataSecurityProposalDecisionResult, String> {
        Ok(DataSecurityProposalDecisionResult {
            proposal_id: request.proposal_id,
            status: "Dismissed".to_string(),
            waits_for_second_approval: false,
        })
    }
}

#[derive(Debug)]
struct MockDataStoreResponder;

#[async_trait]
impl DataStoreResponseBackend for MockDataStoreResponder {
    async fn execute_response(
        &self,
        req: DataStoreResponseRequest,
    ) -> Result<DataStoreResponseResult, String> {
        Ok(DataStoreResponseResult {
            action: req.action.clone(),
            summary: format!("Executed {} on {}.", req.action, req.data_store_name),
            undo_instructions: Some("Re-enable public access in AWS S3 console.".to_string()),
        })
    }
}

fn ch_time_str(ts: chrono::DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

fn ch_date_str(ts: chrono::DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d %H:%M:%S").to_string()
}

#[tokio::test]
async fn no_fake_approval_required_fallback_and_docs_tools_use_real_reader_and_catalog(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let pid = project_id.to_string();

    // 1. Without a writer, all 14 newly-wired write tools fail explicitly with
    //    TOOL_CREATES_NOT_WIRED_MESSAGE (never returning synthetic `"approval_required"`).
    let unwired =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller(project_id, Some(user_id), true));
    for tool in [
        "add_incident_affected_resources",
        "add_alert_affected_resources",
        "run_security_playbook",
        "scrub_data_security_finding",
        "judge_data_security_finding",
        "change_data_security_issue",
        "set_data_store_owners",
        "save_data_security_rule",
        "respond_on_data_store",
        "fix_data_security_issue_with_ai",
        "decide_data_security_proposal",
        "open_code_pull_request",
        "commit_code_to_branch",
        "update_workflow",
    ] {
        let err = unwired
            .execute_observability_tool(&pid, tool, &Map::new())
            .await
            .err()
            .ok_or_else(|| format!("expected {tool} to error without writer"))?;
        assert!(
            err.contains(TOOL_CREATES_NOT_WIRED_MESSAGE),
            "{tool} returned unexpected error: {err}"
        );
    }
    let unknown_err = unwired
        .execute_observability_tool(&pid, "nonexistent_tool_xyz", &Map::new())
        .await
        .err()
        .ok_or("expected unknown tool to error")?;
    assert!(unknown_err.contains("Unknown AI tool"), "{unknown_err}");

    // 2. Unwired DocsToolReader returns DOCS_UNAVAILABLE_MESSAGE (not a dashboard route list).
    let search_unwired = unwired
        .execute_observability_tool(
            &pid,
            "search_docs",
            &args_map(json!({ "query": "monitor" })),
        )
        .await?;
    assert_eq!(search_unwired.text, DOCS_UNAVAILABLE_MESSAGE);
    let read_unwired = unwired
        .execute_observability_tool(
            &pid,
            "read_docs",
            &args_map(json!({ "page": "monitor/website-monitor" })),
        )
        .await?;
    assert_eq!(read_unwired.text, DOCS_UNAVAILABLE_MESSAGE);

    // 3. Wired DocsToolReader searches and extracts specific Markdown sections.
    let with_docs = unwired.with_docs_tool_reader(Arc::new(StaticDocsReader));
    let search_out = with_docs
        .execute_observability_tool(
            &pid,
            "search_docs",
            &args_map(json!({ "query": "monitor" })),
        )
        .await?;
    let search_json: Value = serde_json::from_str(&search_out.text)?;
    assert_eq!(search_json["count"], 1);
    assert_eq!(search_json["pages"][0]["page"], "monitor/website-monitor");

    let read_out = with_docs
        .execute_observability_tool(
            &pid,
            "read_docs",
            &args_map(json!({ "page": "monitor/website-monitor", "section": "#criteria" })),
        )
        .await?;
    let read_json: Value = serde_json::from_str(&read_out.text)?;
    assert_eq!(read_json["section"], "Criteria");
    assert!(read_json["markdown"]
        .as_str()
        .unwrap_or("")
        .contains("Configure status code rules."));
    assert!(!read_json["markdown"]
        .as_str()
        .unwrap_or("")
        .contains("Checks URL uptime."));

    // 4. find_dashboard_page queries the full embedded DashboardPages.json catalog & record routes.
    let page_out = with_docs
        .execute_observability_tool(
            &pid,
            "find_dashboard_page",
            &args_map(json!({ "query": "Notification Methods" })),
        )
        .await?;
    let page_json: Value = serde_json::from_str(&page_out.text)?;
    assert_eq!(page_json["pages"][0]["title"], "Notification Methods");
    assert!(page_json["pages"][0]["path"]
        .as_str()
        .unwrap_or("")
        .contains(&pid));

    let inc_id = Uuid::new_v4();
    let rec_out = with_docs
        .execute_observability_tool(
            &pid,
            "find_dashboard_page",
            &args_map(json!({ "recordType": "Incident", "recordId": inc_id })),
        )
        .await?;
    assert!(rec_out
        .text
        .contains(&format!("/dashboard/{pid}/incidents/{inc_id}")));
    Ok(())
}

#[tokio::test]
async fn live_pg_data_observability_freshness_lineage_and_rule_draft_preview() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", name, slug, version) VALUES ($1, 'DataObs', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("dataobs-{project_id}"))
    .execute(&pool)
    .await?;

    // Seed DataStores for both Data Observability assets and Data Security rule preview.
    let store_eu = Uuid::new_v4();
    let store_us = Uuid::new_v4();
    let store_pub = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", version, "projectId", name, "storeKey", kind, environment, sensitivity, exposure, region, "dataCategories", "isArchived")
           VALUES ($1, 1, $4, 'prod-eu-customers', 'eu-1', 'Postgres', 'Production', 'Confidential', 'Private', 'eu-west-1', '["Personal"]'::jsonb, FALSE),
                  ($2, 1, $4, 'prod-us-customers', 'us-1', 'Postgres', 'Production', 'Confidential', 'Private', 'us-east-1', '["Personal"]'::jsonb, FALSE),
                  ($3, 1, $4, 'public-docs-bucket', 'pub-1', 'S3', 'Production', 'Public', 'Public', 'us-east-1', '["Personal"]'::jsonb, FALSE)"#,
    )
    .bind(store_eu)
    .bind(store_us)
    .bind(store_pub)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let team_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'Data Platform', $3)"#)
        .bind(team_id)
        .bind(project_id)
        .bind(format!("dp-{team_id}"))
        .execute(&pool)
        .await?;

    // Seed 3-hop DataAsset lineage: raw.orders (late + open alert) -> stg.orders -> mart.revenue
    let raw_id = Uuid::new_v4();
    let stg_id = Uuid::new_v4();
    let mart_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataAsset" ("_id", version, "projectId", "dataStoreId", "assetKey", "assetKind", "schemaName", name, "dataStoreName", "dataStoreKind", "isDropped", "lastChangedAt", "lateAt", "updateIntervalInSeconds", "rowCount")
           VALUES ($1, 1, $4, $5, 'raw.orders', 'Table', 'raw', 'orders', 'warehouse', 'Postgres', FALSE, $6, $7, 3600, 10000),
                  ($2, 1, $4, $5, 'stg.orders', 'Table', 'stg', 'orders', 'warehouse', 'Postgres', FALSE, $8, $9, 3600, 9500),
                  ($3, 1, $4, $5, 'mart.revenue', 'Table', 'mart', 'revenue', 'warehouse', 'Postgres', FALSE, $8, $9, 3600, 500)"#,
    )
    .bind(raw_id)
    .bind(stg_id)
    .bind(mart_id)
    .bind(project_id)
    .bind(store_eu)
    .bind(now - ChronoDuration::hours(5))
    .bind(now - ChronoDuration::hours(1))
    .bind(now - ChronoDuration::minutes(10))
    .bind(now + ChronoDuration::hours(1))
    .execute(&pool)
    .await?;

    let pipeline_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataPipeline" ("_id", version, "projectId", "pipelineKey", "jobName", "jobNamespace", "lastRunState")
           VALUES ($1, 1, $2, 'dbt-orders', 'dbt_build_orders', 'prod', 'Completed')"#,
    )
    .bind(pipeline_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataAssetLineage" ("_id", version, "projectId", "edgeKey", "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "firstSeenAt", "lastSeenAt")
           VALUES (gen_random_uuid(), 1, $1, 'e1', $2, $3, $5, NOW(), NOW()),
                  (gen_random_uuid(), 1, $1, 'e2', $3, $4, $5, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(raw_id)
    .bind(stg_id)
    .bind(mart_id)
    .bind(pipeline_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataCheck" ("_id", version, "projectId", "dataAssetId", name, "checkType", "intervalInMinutes", "isEnabled", "isManagedByFile", health, "lastRunStatus")
           VALUES (gen_random_uuid(), 1, $1, $2, 'Row count > 0', 'RowCount', 60, TRUE, FALSE, 'Healthy', 'Passed')"#,
    )
    .bind(project_id)
    .bind(stg_id)
    .execute(&pool)
    .await?;

    // Open DataAlert on raw.orders
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState", "isResolvedState", "isArchived")
           VALUES ($1, 1, $2, 'Open', '#dc2626', 1, TRUE, FALSE, FALSE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'High', $3, '#dc2626', 1, FALSE)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{alert_sev}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'raw.orders is late', $3, $4)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataAlert" ("_id", version, "projectId", "alertId", "dataAssetId")
           VALUES (gen_random_uuid(), 1, $1, $2, $3)"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .bind(raw_id)
    .execute(&pool)
    .await?;

    let exec = PgClickHouseToolExecutor::new(pool.clone(), None, caller(project_id, None, false));

    // 1. Freshness checks real late/fresh status, checks, pipelines, and open alerts.
    let raw_fresh = exec
        .execute_observability_tool(
            &pid,
            "get_data_table_freshness",
            &args_map(json!({ "table": "raw.orders" })),
        )
        .await?;
    let raw_json: Value = serde_json::from_str(&raw_fresh.text)?;
    assert_eq!(raw_json["tables"][0]["freshnessStatus"], "late");
    assert_eq!(raw_json["tables"][0]["openAlertCount"], 1);

    let stg_fresh = exec
        .execute_observability_tool(
            &pid,
            "get_data_table_freshness",
            &args_map(json!({ "table": "stg.orders" })),
        )
        .await?;
    let stg_json: Value = serde_json::from_str(&stg_fresh.text)?;
    assert_eq!(stg_json["tables"][0]["freshnessStatus"], "fresh");
    assert_eq!(
        stg_json["tables"][0]["checks"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        stg_json["tables"][0]["writingPipelines"][0]["jobName"],
        "dbt_build_orders"
    );

    // 2. Lineage traverses multi-hop BFS and puts unhealthy raw.orders first.
    let lin_full = exec
        .execute_observability_tool(
            &pid,
            "get_data_table_lineage",
            &args_map(json!({ "table": "mart.revenue", "depth": 3 })),
        )
        .await?;
    let lin_json: Value = serde_json::from_str(&lin_full.text)?;
    let up = lin_json["lineages"][0]["upstream"]
        .as_array()
        .ok_or("upstream array")?;
    assert_eq!(up.len(), 2);
    assert_eq!(up[0]["table"], "raw.orders");
    assert_eq!(up[0]["isUnhealthy"], true);
    assert_eq!(up[0]["distance"], 2);
    assert_eq!(up[1]["table"], "stg.orders");
    assert_eq!(up[1]["distance"], 1);

    let lin_d1 = exec
        .execute_observability_tool(
            &pid,
            "get_data_table_lineage",
            &args_map(json!({ "table": "mart.revenue", "depth": 1 })),
        )
        .await?;
    let lin_d1_json: Value = serde_json::from_str(&lin_d1.text)?;
    assert_eq!(lin_d1_json["lineages"][0]["upstreamCount"], 1);

    // 3. draft_data_security_rule previews real residency violations & regex matches against PG.
    let res_draft = exec
        .execute_observability_tool(
            &pid,
            "draft_data_security_rule",
            &args_map(json!({ "sentence": "Personal data must stay in eu-west-1" })),
        )
        .await?;
    let res_json: Value = serde_json::from_str(&res_draft.text)?;
    assert_eq!(res_json["draft"]["kind"], "residency");
    assert_eq!(res_json["preview"]["matchedCount"], 2); // Public store excluded
    assert_eq!(res_json["preview"]["breakingCount"], 1);
    assert_eq!(
        res_json["preview"]["breaking"][0]["name"],
        "prod-us-customers"
    );

    let own_draft = exec
        .execute_observability_tool(
            &pid,
            "draft_data_security_rule",
            &args_map(json!({
                "kind": "owner",
                "name": "Prod EU Owner",
                "nameRegexPattern": "^prod-eu-",
                "owners": ["Data Platform", "Ghost Team"]
            })),
        )
        .await?;
    let own_json: Value = serde_json::from_str(&own_draft.text)?;
    assert_eq!(own_json["preview"]["matchedCount"], 1);
    assert_eq!(
        own_json["preview"]["matched"][0]["name"],
        "prod-eu-customers"
    );
    assert_eq!(own_json["preview"]["resolvedOwners"][0], "Data Platform");
    assert_eq!(own_json["preview"]["notFound"][0], "Ghost Team");
    Ok(())
}

#[tokio::test]
async fn live_ch_rollback_profiles_security_events_and_baseline_anomaly() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    const CH_TABLES: [&str; 6] = [
        "ChangeEventV1",
        "ProfileSampleItemV3",
        "ProfileItemV3",
        "SecurityEventItemV1",
        "MetricItemV3",
        "MetricBaselineHourly",
    ];
    let Some((ch_db, ch)) = ou_db_ch::testing::fresh_clickhouse_tables(&CH_TABLES).await? else {
        return Ok(());
    };
    let server = ch_db.server();
    let reads: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?);

    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let service_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let now = Utc::now();
    let retention = ch_date_str(now + ChronoDuration::days(14));

    // Seed PG project, KubernetesCluster, and connected remediation-ready KubernetesAiAgent.
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", name, slug, version) VALUES ($1, 'CHTest', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("chtest-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode")
           VALUES ($1, 1, $2, 'prod-eks', 'prod-eks', 'prod-eks', 'Suggest')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents")
           VALUES (gen_random_uuid(), 1, $1, 'Test LLM', $2, 'OpenAI', TRUE, FALSE, 0)"#,
    )
    .bind(project_id)
    .bind(format!("llm-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" ("_id", version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", "agentVersion", posture)
           VALUES (gen_random_uuid(), 1, $1, $2, 'connected', NOW(), '18.8.0', '{"clusterIdentifier":"prod-eks","inCluster":true,"allowWrites":true,"writeNamespaces":["prod"]}'::jsonb)"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .execute(&pool)
    .await?;

    // 1. Seed ChangeEventV1 rows for roll_back_change (valid deploy, non-deploy, and later change).
    let valid_change_id = Uuid::new_v4().to_string();
    let non_deploy_id = Uuid::new_v4().to_string();
    let superseded_id = Uuid::new_v4().to_string();
    let newer_change_id = Uuid::new_v4().to_string();
    let change_ndjson = [
        json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time_str(now - ChronoDuration::minutes(20)),
            "eventType": "Deployment",
            "title": "Roll out checkout-api v2.1",
            "description": "Image bump",
            "attributes": {
                "k8s.deployment.name": "checkout-api",
                "k8s.namespace.name": "prod",
                "oneuptime.kubernetes.cluster.id": cluster_id.to_string(),
                "service.version": "v2.1",
                "oneuptime.change.previous_version": "v2.0"
            },
            "attributeKeys": ["k8s.deployment.name", "k8s.namespace.name", "oneuptime.kubernetes.cluster.id"],
            "retentionDate": retention,
            "_id": valid_change_id,
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time_str(now - ChronoDuration::minutes(15)),
            "eventType": "ConfigChange",
            "title": "Feature flag toggled",
            "description": "Not a k8s deployment",
            "attributes": {},
            "attributeKeys": [],
            "retentionDate": retention,
            "_id": non_deploy_id,
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time_str(now - ChronoDuration::minutes(30)),
            "eventType": "Deployment",
            "title": "Roll out billing-api v1.0",
            "description": "Older rollout",
            "attributes": {
                "k8s.deployment.name": "billing-api",
                "k8s.namespace.name": "prod",
                "oneuptime.kubernetes.cluster.id": cluster_id.to_string(),
            },
            "attributeKeys": ["k8s.deployment.name", "k8s.namespace.name", "oneuptime.kubernetes.cluster.id"],
            "retentionDate": retention,
            "_id": superseded_id,
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time_str(now - ChronoDuration::minutes(10)),
            "eventType": "Deployment",
            "title": "Roll out billing-api v1.1",
            "description": "Later rollout",
            "attributes": {
                "k8s.deployment.name": "billing-api",
                "k8s.namespace.name": "prod",
                "oneuptime.kubernetes.cluster.id": cluster_id.to_string(),
            },
            "attributeKeys": ["k8s.deployment.name", "k8s.namespace.name", "oneuptime.kubernetes.cluster.id"],
            "retentionDate": retention,
            "_id": newer_change_id,
            "createdAt": ch_date_str(now),
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    ch.insert_json_each_row_bytes("ChangeEventV1", change_ndjson.as_bytes())
        .await?;

    // 2. Seed ProfileSampleItemV3 rows across before (T-90m..T-30m) and after (T-30m..now).
    let change_ts = now - ChronoDuration::minutes(30);
    let profile_ndjson = [
        // Before: fast_path 80%, lib_hash 20%
        json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "profileId": "p-before-1",
            "time": ch_time_str(change_ts - ChronoDuration::minutes(20)),
            "timeUnixNano": 1_u64,
            "stacktrace": ["fast_path@src/checkout.rs:42", "handle_req@src/router.rs:10"],
            "stacktraceHash": "h1",
            "frameTypes": ["native", "native"],
            "value": 80_u64,
            "profileType": "cpu",
            "labels": {},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "profileId": "p-before-2",
            "time": ch_time_str(change_ts - ChronoDuration::minutes(15)),
            "timeUnixNano": 2_u64,
            "stacktrace": ["lodash_clone@node_modules/lodash/index.js:9", "fast_path@src/checkout.rs:45"],
            "stacktraceHash": "h2",
            "frameTypes": ["js", "js"],
            "value": 20_u64,
            "profileType": "cpu",
            "labels": {},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        // After: slow_regex 75% (new/regressed!), lodash_clone 15%, fast_path 10%
        json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "profileId": "p-after-1",
            "time": ch_time_str(change_ts + ChronoDuration::minutes(10)),
            "timeUnixNano": 3_u64,
            "stacktrace": ["slow_regex@src/checkout.rs:99", "handle_req@src/router.rs:12"],
            "stacktraceHash": "h3",
            "frameTypes": ["native", "native"],
            "value": 75_u64,
            "profileType": "cpu",
            "labels": {},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "profileId": "p-after-2",
            "time": ch_time_str(change_ts + ChronoDuration::minutes(12)),
            "timeUnixNano": 4_u64,
            "stacktrace": ["lodash_clone@node_modules/lodash/index.js:9", "slow_regex@src/checkout.rs:101", "handle_req@src/router.rs:12"],
            "stacktraceHash": "h4",
            "frameTypes": ["js", "js", "js"],
            "value": 15_u64,
            "profileType": "cpu",
            "labels": {},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "profileId": "p-after-3",
            "time": ch_time_str(change_ts + ChronoDuration::minutes(15)),
            "timeUnixNano": 5_u64,
            "stacktrace": ["fast_path@src/checkout.rs:42", "handle_req@src/router.rs:10"],
            "stacktraceHash": "h1",
            "frameTypes": ["native", "native"],
            "value": 10_u64,
            "profileType": "cpu",
            "labels": {},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    ch.insert_json_each_row_bytes("ProfileSampleItemV3", profile_ndjson.as_bytes())
        .await?;

    // 3. Seed SecurityEventItemV1 rows with distinct filters/entities.
    let mut ev1 = Map::new();
    for (k, v) in [
        ("projectId", json!(pid)),
        ("primaryEntityId", json!(service_id.to_string())),
        ("primaryEntityType", json!("Host")),
        (
            "time",
            json!(ch_time_str(now - ChronoDuration::minutes(12))),
        ),
        ("eventUid", json!("ev-1")),
        ("categoryUid", json!(1)),
        ("categoryName", json!("System Activity")),
        ("classUid", json!(1007)),
        ("className", json!("Process Activity")),
        ("activityName", json!("Launch")),
        ("severityId", json!(5)),
        ("severityName", json!("Critical")),
        ("statusName", json!("Success")),
        ("message", json!("Suspicious PowerShell execution")),
        ("vendorName", json!("CrowdStrike")),
        ("productName", json!("Falcon")),
        ("ruleId", json!("r-ps")),
        ("ruleName", json!("Encoded PowerShell")),
        ("mitreTactics", json!(["Execution"])),
        ("mitreTechniques", json!(["T1059.001"])),
        ("principalUser", json!("alice")),
        ("principalHost", json!("web-01")),
        ("principalIp", json!("10.0.0.5")),
        ("principalProcess", json!("cmd.exe")),
        ("processName", json!("powershell.exe")),
        ("processPath", json!("C:\\Windows\\powershell.exe")),
        (
            "processCommandLine",
            json!("powershell.exe -nop -enc SQBFAFgA"),
        ),
        ("parentProcessName", json!("cmd.exe")),
        ("observables", json!(["alice", "web-01", "10.0.0.5"])),
        ("retentionDate", json!(retention)),
        ("_id", json!(Uuid::new_v4().to_string())),
        ("createdAt", json!(ch_date_str(now))),
    ] {
        ev1.insert(k.to_string(), v);
    }
    let mut ev2 = Map::new();
    for (k, v) in [
        ("projectId", json!(pid)),
        ("primaryEntityId", json!(service_id.to_string())),
        ("primaryEntityType", json!("Host")),
        ("time", json!(ch_time_str(now - ChronoDuration::minutes(8)))),
        ("eventUid", json!("ev-2")),
        ("categoryUid", json!(3)),
        ("categoryName", json!("Identity")),
        ("classUid", json!(3002)),
        ("className", json!("Authentication")),
        ("activityName", json!("Logon")),
        ("severityId", json!(2)),
        ("severityName", json!("Low")),
        ("statusName", json!("Success")),
        ("message", json!("Normal SSO sign-in")),
        ("vendorName", json!("Okta")),
        ("productName", json!("SSO")),
        ("principalUser", json!("bob")),
        ("principalHost", json!("laptop-02")),
        ("principalIp", json!("10.0.0.99")),
        ("observables", json!(["bob", "laptop-02", "10.0.0.99"])),
        ("retentionDate", json!(retention)),
        ("_id", json!(Uuid::new_v4().to_string())),
        ("createdAt", json!(ch_date_str(now))),
    ] {
        ev2.insert(k.to_string(), v);
    }
    let sec_ndjson = [Value::Object(ev1), Value::Object(ev2)]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    ch.insert_json_each_row_bytes("SecurityEventItemV1", sec_ndjson.as_bytes())
        .await?;

    // 4. Seed MetricItemV3 rows: 10 historical baseline points around 100±2 + 1 spike at 500!
    let mut metric_rows = Vec::new();
    for (idx, val) in [
        98.0, 99.0, 100.0, 101.0, 102.0, 99.5, 100.5, 98.5, 101.5, 100.0,
    ]
    .iter()
    .enumerate()
    {
        let ts = now - ChronoDuration::hours((idx as i64) + 2);
        metric_rows.push(json!({
            "projectId": pid,
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "name": "checkout.latency.ms",
            "metricPointType": "Gauge",
            "time": ch_time_str(ts),
            "timeUnixNano": (idx as u64) + 1,
            "attributes": {},
            "attributeKeys": [],
            "monitorStepId": "",
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "value": val,
            "bucketCounts": [],
            "explicitBounds": [],
            "positiveBucketCounts": [],
            "negativeBucketCounts": [],
            "summaryQuantiles": [],
            "summaryValues": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }));
    }
    // Recent spike at 500.0
    metric_rows.push(json!({
        "projectId": pid,
        "primaryEntityId": service_id.to_string(),
        "primaryEntityType": "Service",
        "name": "checkout.latency.ms",
        "metricPointType": "Gauge",
        "time": ch_time_str(now - ChronoDuration::minutes(3)),
        "timeUnixNano": 999_u64,
        "attributes": {},
        "attributeKeys": [],
        "monitorStepId": "",
        "entityKeys": [],
        "serviceEntityKey": "",
        "hostEntityKey": "",
        "k8sPodEntityKey": "",
        "k8sNodeEntityKey": "",
        "k8sClusterEntityKey": "",
        "containerEntityKey": "",
        "value": 500.0,
        "bucketCounts": [],
        "explicitBounds": [],
        "positiveBucketCounts": [],
        "negativeBucketCounts": [],
        "summaryQuantiles": [],
        "summaryValues": [],
        "retentionDate": retention,
        "_id": Uuid::new_v4().to_string(),
        "createdAt": ch_date_str(now),
    }));
    let metric_ndjson = metric_rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    ch.insert_json_each_row_bytes("MetricItemV3", metric_ndjson.as_bytes())
        .await?;

    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&reads)),
        caller(project_id, None, true),
    );

    // --- Verify roll_back_change ---
    let rb_ok = exec
        .execute_observability_tool(
            &pid,
            "roll_back_change",
            &args_map(
                json!({ "changeId": valid_change_id, "reason": "500s spiked right after deploy" }),
            ),
        )
        .await?;
    let rb_json: Value = serde_json::from_str(&rb_ok.text)?;
    assert_eq!(
        rb_json["command"],
        "kubectl rollout undo deployment/checkout-api -n prod"
    );
    assert!(!rb_ok.text.contains("--change-id="));
    assert_eq!(rb_json["policyVerdict"], "RequiresApproval");

    let non_deploy_err = exec
        .execute_observability_tool(
            &pid,
            "roll_back_change",
            &args_map(json!({ "changeId": non_deploy_id })),
        )
        .await
        .err()
        .ok_or("expected non-deployment rollback to be refused")?;
    assert!(
        non_deploy_err.contains("names no Kubernetes Deployment"),
        "{non_deploy_err}"
    );

    // However many other changes the project recorded since, a later rollout is seen.
    let other_changes = (0..600)
        .map(|number| {
            json!({
                "projectId": pid,
                "time": ch_time_str(now - ChronoDuration::minutes(25)),
                "eventType": "ConfigChange",
                "title": format!("Setting {number} changed"),
                "attributes": { "k8s.namespace.name": "prod" },
                "retentionDate": retention,
                "_id": Uuid::new_v4().to_string(),
                "createdAt": ch_date_str(now),
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    ch.insert_json_each_row_bytes("ChangeEventV1", other_changes.as_bytes())
        .await?;
    let superseded_err = exec
        .execute_observability_tool(
            &pid,
            "roll_back_change",
            &args_map(json!({ "changeId": superseded_id })),
        )
        .await
        .err()
        .ok_or("expected superseded rollback to be refused")?;
    assert!(superseded_err.contains("later change"), "{superseded_err}");

    // --- Verify profiles (hotspots, compare, function) ---
    let hot = exec
        .execute_observability_tool(
            &pid,
            "get_profile_hotspots",
            &args_map(json!({
                "startTime": change_ts.to_rfc3339(),
                "endTime": (now + ChronoDuration::minutes(1)).to_rfc3339(),
                "profileType": "cpu",
                "onlyOwnCode": true
            })),
        )
        .await?;
    let hot_json: Value = serde_json::from_str(&hot.text)?;
    assert_eq!(hot_json["hotspots"][0]["function"], "slow_regex");
    assert_eq!(hot_json["hotspots"][0]["ownCodeSharePct"], 90.0); // 75 self + 15 calling lodash
    assert!(hot_json["hotspots"]
        .as_array()
        .ok_or("hotspots")?
        .iter()
        .all(|h| h["function"] != "lodash_clone"));

    let cmp = exec
        .execute_observability_tool(
            &pid,
            "compare_profiles",
            &args_map(json!({
                "changeTime": change_ts.to_rfc3339(),
                "windowMinutes": 35,
                "profileType": "cpu"
            })),
        )
        .await?;
    let cmp_json: Value = serde_json::from_str(&cmp.text)?;
    assert_eq!(cmp_json["slower"][0]["function"], "slow_regex");
    assert_eq!(cmp_json["slower"][0]["status"], "new");
    assert_eq!(cmp_json["faster"][0]["function"], "fast_path");

    let func = exec
        .execute_observability_tool(
            &pid,
            "get_profile_function",
            &args_map(json!({
                "functionName": "slow_regex",
                "startTime": change_ts.to_rfc3339(),
                "endTime": (now + ChronoDuration::minutes(1)).to_rfc3339(),
                "beforeStartTime": (change_ts - ChronoDuration::minutes(35)).to_rfc3339(),
                "beforeEndTime": change_ts.to_rfc3339(),
            })),
        )
        .await?;
    let func_json: Value = serde_json::from_str(&func.text)?;
    assert_eq!(func_json["found"], true);
    assert_eq!(func_json["hottestLine"], 99);
    assert_eq!(func_json["callers"][0]["function"], "handle_req");
    assert_eq!(func_json["callees"][0]["function"], "lodash_clone");
    assert_eq!(func_json["beforeComparison"]["beforeSelfSharePct"], 0.0);

    // --- Verify security events (filters, summary, entity activity) ---
    let sec_filtered = exec
        .execute_observability_tool(
            &pid,
            "search_security_events",
            &args_map(json!({
                "severityNames": ["Critical"],
                "principalUser": "alice",
                "processName": "powershell",
                "commandLineSearchText": "-enc"
            })),
        )
        .await?;
    let sec_json: Value = serde_json::from_str(&sec_filtered.text)?;
    assert_eq!(sec_json["count"], 1);
    assert_eq!(sec_json["events"][0]["principalUser"], "alice");
    assert_eq!(sec_json["events"][0]["processName"], "powershell.exe");

    let sec_sum = exec
        .execute_observability_tool(
            &pid,
            "security_event_summary",
            &args_map(json!({ "observable": "bob" })),
        )
        .await?;
    let sum_json: Value = serde_json::from_str(&sec_sum.text)?;
    assert_eq!(sum_json["count"], 1);
    assert_eq!(sum_json["summary"][0]["className"], "Authentication");

    let act = exec
        .execute_observability_tool(
            &pid,
            "security_entity_activity",
            &args_map(json!({ "values": ["alice", "unknown-user"], "hours": 24 })),
        )
        .await?;
    let act_json: Value = serde_json::from_str(&act.text)?;
    assert_eq!(act_json["count"], 1);
    assert_eq!(act_json["activity"][0]["value"], "alice");
    assert_eq!(act_json["activity"][0]["events"], 1);
    assert_eq!(act_json["activity"][0]["worstSeverity"], "Critical");
    assert_eq!(act_json["activity"][1]["value"], "unknown-user");
    assert_eq!(act_json["activity"][1]["events"], 0);

    // --- Verify baseline_anomaly (real statistical anomaly detection + scope check) ---
    let anom = exec
        .execute_observability_tool(
            &pid,
            "baseline_anomaly",
            &args_map(json!({ "metricName": "checkout.latency.ms", "sensitivity": "Medium" })),
        )
        .await?;
    let anom_json: Value = serde_json::from_str(&anom.text)?;
    assert_eq!(anom_json["isAnomalous"], true);
    assert!(anom_json["zScore"].as_f64().unwrap_or(0.0) > 100.0);
    assert!(anom_json["verdict"]
        .as_str()
        .unwrap_or("")
        .contains("anomalous"));

    // Invalid sensitivity refused
    assert!(exec
        .execute_observability_tool(
            &pid,
            "baseline_anomaly",
            &args_map(json!({ "metricName": "checkout.latency.ms", "sensitivity": "Extreme" })),
        )
        .await
        .is_err());

    // Scoped caller without entityId refused
    let scoped_exec = exec.with_telemetry_scopes(BTreeMap::from([(
        "MetricItemV3".to_string(),
        TelemetryScope {
            readable_ids: Some(vec![service_id.to_string()]),
            blocked_ids: Vec::new(),
        },
    )]));
    let scope_err = scoped_exec
        .execute_observability_tool(
            &pid,
            "baseline_anomaly",
            &args_map(json!({ "metricName": "checkout.latency.ms" })),
        )
        .await
        .err()
        .ok_or("expected scoped project-wide baseline to fail")?;
    assert!(scope_err.contains("entityId"), "{scope_err}");
    Ok(())
}

#[tokio::test]
async fn live_pg_all_14_newly_wired_write_tools_enforce_rbac_and_persist_real_effects() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let pid = project_id.to_string();

    // Seed projects, user, team, label, host, incident, alert, security case/playbooks,
    // data store/finding/issue/proposal, code repo, workflow.
    sqlx::query(r#"INSERT INTO "User" ("_id", name, email, slug, version) VALUES ($1, 'Alice Ops', 'alice-ops@example.test', $2, 1)"#)
        .bind(user_id)
        .bind(format!("alice-{user_id}"))
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", name, slug, version)
           VALUES ($1, 'P1', $2, 1), ($3, 'P2', $4, 1)"#,
    )
    .bind(project_id)
    .bind(format!("p1-{project_id}"))
    .bind(other_project_id)
    .bind(format!("p2-{other_project_id}"))
    .execute(&pool)
    .await?;

    let team_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'SecOps', $3)"#)
        .bind(team_id)
        .bind(project_id)
        .bind(format!("secops-{team_id}"))
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", version, "projectId", "teamId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, TRUE, NOW())"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let label_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color, "isArchived") VALUES ($1, 1, $2, 'PII', $3, '#ef4444', FALSE)"#)
        .bind(label_id)
        .bind(project_id)
        .bind(format!("pii-{label_id}"))
        .execute(&pool)
        .await?;

    // Hosts (owned + cross-tenant)
    let host_id = Uuid::new_v4();
    let other_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier")
           VALUES ($1, 1, $2, 'prod-host-1', 'prod-host-1', 'prod-host-1'), ($3, 1, $4, 'other-host', 'other-host', 'other-host')"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(other_host_id)
    .bind(other_project_id)
    .execute(&pool)
    .await?;

    // Incident & Alert
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isArchived") VALUES ($1, 1, $2, 'Open', $3, '#dc2626', 1, TRUE, FALSE)"#)
        .bind(inc_state).bind(project_id).bind(format!("is-{inc_state}")).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived") VALUES ($1, 1, $2, 'SEV1', $3, '#dc2626', 1, FALSE)"#)
        .bind(inc_sev).bind(project_id).bind(format!("isev-{inc_sev}")).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "declaredAt") VALUES ($1, 1, $2, 'Inc 1', $3, $4, $5, NOW())"#)
        .bind(inc_id).bind(project_id).bind(format!("inc-{inc_id}")).bind(inc_state).bind(inc_sev).execute(&pool).await?;

    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState", "isArchived") VALUES ($1, 1, $2, 'Open', '#f59e0b', 1, TRUE, FALSE)"#)
        .bind(alert_state).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived") VALUES ($1, 1, $2, 'High', $3, '#f59e0b', 1, FALSE)"#)
        .bind(alert_sev).bind(project_id).bind(format!("asev-{alert_sev}")).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Alert" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId") VALUES ($1, 1, $2, 'Alert 1', $3, $4)"#)
        .bind(alert_id).bind(project_id).bind(alert_state).bind(alert_sev).execute(&pool).await?;

    // Security case & playbooks (enabled + disabled)
    let sc_status = Uuid::new_v4();
    let sc_prio = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    let pb_on = Uuid::new_v4();
    let pb_off = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "SecurityCaseStatus" ("_id", version, "projectId", name, slug, color, "order") VALUES ($1, 1, $2, 'Open', $3, '#dc2626', 1)"#)
        .bind(sc_status).bind(project_id).bind(format!("scs-{sc_status}")).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "SecurityCasePriority" ("_id", version, "projectId", name, slug, color, "order") VALUES ($1, 1, $2, 'High', $3, '#dc2626', 1)"#)
        .bind(sc_prio).bind(project_id).bind(format!("scp-{sc_prio}")).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "SecurityCase" ("_id", version, "projectId", title, "securityCaseStatusId", "securityCasePriorityId") VALUES ($1, 1, $2, 'Case 1', $3, $4)"#)
        .bind(case_id).bind(project_id).bind(sc_status).bind(sc_prio).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" ("_id", version, "projectId", name, "isEnabled", trigger, steps)
           VALUES ($1, 1, $3, 'Isolate Host', TRUE, 'Manual', '[]'::jsonb),
                  ($2, 1, $3, 'Disabled PB', FALSE, 'Manual', '[]'::jsonb)"#,
    )
    .bind(pb_on).bind(pb_off).bind(project_id).execute(&pool).await?;

    // DataStore (telemetry + cloud), DataStoreFinding, DataSecurityIssue, DataSecurityAiProposal
    let log_store = Uuid::new_v4();
    let cloud_store = Uuid::new_v4();
    let cloud_acct = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", version, "projectId", name, provider, "accountId", environment, "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled")
           VALUES ($1, 1, $2, 'AWS Prod', 'AWS', '123456789012', 'Production', 'Suggest', TRUE, TRUE)"#,
    )
    .bind(cloud_acct).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", version, "projectId", name, "storeKey", kind, environment, sensitivity, exposure, "cloudAccountId", "isArchived")
           VALUES ($1, 1, $3, 'app-logs', 'logs-1', 'TelemetryLogs', 'Production', 'Confidential', 'Private', NULL, FALSE),
                  ($2, 1, $3, 'customer-s3', 's3-1', 'S3', 'Production', 'Confidential', 'Public', $4, FALSE)"#,
    )
    .bind(log_store).bind(cloud_store).bind(project_id).bind(cloud_acct).execute(&pool).await?;

    let finding_1 = Uuid::new_v4();
    let finding_2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", version, "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName", location, confidence)
           VALUES ($1, 1, $3, $4, 'fk-1', 'email', 'Email Address', 'attribute.user_email', 'High'),
                  ($2, 1, $3, $4, 'fk-2', 'email', 'Email Address', 'attribute.user_email', 'High')"#,
    )
    .bind(finding_1).bind(finding_2).bind(project_id).bind(log_store).execute(&pool).await?;

    let ds_issue = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", version, "projectId", "dataStoreId", "issueKey", "checkId", title, severity, status)
           VALUES ($1, 1, $2, $3, 'ik-1', 'public-bucket', 'S3 bucket is public', 'High', 'Open')"#,
    )
    .bind(ds_issue).bind(project_id).bind(cloud_store).execute(&pool).await?;

    let prop_ok = Uuid::new_v4();
    let prop_dt = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", version, "projectId", "dataSecurityIssueId", "dataStoreId", kind, status, title, autonomy, safety, work, "planKey", "planFingerprint", "riskScore")
           VALUES ($1, 1, $3, $4, $5, 'ScrubTelemetry', 'Proposed', 'Scrub email in logs', 'Suggest', 'MaskOnly', 'Contain', 'pk-1', 'fp-123', 40),
                  ($2, 1, $3, $4, $5, 'AddDataType', 'Proposed', 'Add custom ID', 'Suggest', 'ChangesWhatScansLookFor', 'Judge', 'pk-2', 'fp-456', 20)"#,
    )
    .bind(prop_ok).bind(prop_dt).bind(project_id).bind(ds_issue).bind(log_store).execute(&pool).await?;

    // CodeRepository (GitHub + bare Git)
    let gh_repo = Uuid::new_v4();
    let git_repo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", version, "projectId", name, slug, "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES ($1, 1, $3, 'app-repo', $4, 'GitHub', 'acme', 'backend', 'main'),
                  ($2, 1, $3, 'bare-git', $5, 'Git', 'acme', 'bare', 'main')"#,
    )
    .bind(gh_repo).bind(git_repo).bind(project_id).bind(format!("gh-{gh_repo}")).bind(format!("git-{git_repo}")).execute(&pool).await?;

    // Workflow
    let wf_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", version, "projectId", name, slug, description, "isEnabled", "isArchived", "graphRevision")
           VALUES ($1, 1, $2, 'Old Workflow', $3, 'Before', FALSE, FALSE, 1)"#,
    )
    .bind(wf_id).bind(project_id).bind(format!("wf-{wf_id}")).execute(&pool).await?;

    let whose_change = Arc::new(WhoseChange::default());
    let mut hooks = PgHookRegistry::new();
    hooks.register("Workflow", whose_change.clone())?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let code_tasks = Arc::new(CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::new("jwt-real-handlers")),
        Arc::clone(&service),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    ));
    let llm_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', $3, 'OpenAI', 'gpt-4o', TRUE)"#,
    )
    .bind(llm_id)
    .bind(project_id)
    .bind(format!("llm-{}", llm_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ($1, 1, $2, 'Runner', $3, 'test-key', FALSE, TRUE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{}", runner_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = 'inst-1' WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "gitHubAppInstallationId" = 'inst-1' WHERE "projectId" = $1 AND "repositoryHostedAt" = 'GitHub'"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let exec =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller(project_id, Some(user_id), true))
            .with_record_writer(
                Arc::clone(&service),
                props_with_perms(project_id, user_id, &["ProjectOwner"]),
            )
            .with_code_writer(Arc::new(MockCodeWriter))
            .with_data_store_responder(Arc::new(MockDataStoreResponder))
            .with_data_security_proposal_backend(Arc::new(MockDataSecurityProposalBackend))
            .with_code_tasks(code_tasks);

    // 1 & 2. add_incident_affected_resources + add_alert_affected_resources (blocks cross-tenant host!)
    let run = async |tool: &str, args: Value| told(&exec, project_id, tool, args).await;
    let linked = run(
        "add_incident_affected_resources",
        json!({
            "incidentId": inc_id,
            "affectedResources": [
                { "resourceType": "Host", "resourceId": host_id },
                { "resourceType": "Host", "resourceId": other_host_id }
            ]
        }),
    )
    .await?;
    assert!(
        linked.contains(&format!("Not linked: No host with ID {other_host_id} ")),
        "{linked}"
    );
    run(
        "add_alert_affected_resources",
        json!({
            "alertId": alert_id,
            "affectedResources": [{ "resourceType": "Host", "resourceId": host_id }]
        }),
    )
    .await?;
    let links: (Vec<Uuid>, Vec<Uuid>) = sqlx::query_as(
        r#"SELECT ARRAY(SELECT "hostId" FROM "IncidentHost" WHERE "incidentId" = $1),
                  ARRAY(SELECT "hostId" FROM "AlertHost" WHERE "alertId" = $2)"#,
    )
    .bind(inc_id)
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(links, (vec![host_id], vec![host_id]));

    // 3. run_security_playbook (refuses disabled playbook, starts enabled playbook)
    let play = async |playbook: Uuid| {
        run(
            "run_security_playbook",
            json!({ "securityCaseId": case_id, "securityPlaybookId": playbook }),
        )
        .await
    };
    assert_eq!(
        play(pb_off).await.err().as_deref(),
        Some("Playbook not found, turned off, or you do not have access to it.")
    );
    let started = play(pb_on).await?;
    assert!(started.starts_with("Started the playbook "), "{started}");

    // 4. scrub_data_security_finding creates LogScrubRule & marks finding scrubbed
    let scrub = exec
        .execute_observability_tool(
            &pid,
            "scrub_data_security_finding",
            &args_map(json!({ "dataStoreFindingId": finding_1 })),
        )
        .await?;
    assert!(scrub.text.contains("LogScrubRule"), "{}", scrub.text);
    let is_scrubbed: bool =
        sqlx::query_scalar(r#"SELECT "isScrubbed" FROM "DataStoreFinding" WHERE "_id" = $1"#)
            .bind(finding_1)
            .fetch_one(&pool)
            .await?;
    assert!(is_scrubbed);

    // 5. judge_data_security_finding with alsoSimilar updates both matching findings
    let judged = exec
        .execute_observability_tool(
            &pid,
            "judge_data_security_finding",
            &args_map(json!({
                "dataStoreFindingId": finding_1,
                "decision": "not-sensitive",
                "reason": "Synthetic test fixture",
                "alsoSimilar": true
            })),
        )
        .await?;
    let judged_json: Value = serde_json::from_str(&judged.text)?;
    assert_eq!(judged_json["similarUpdated"], 1);

    // 6. change_data_security_issue (accept-risk, assign, reopen, past-date refusal)
    assert!(exec
        .execute_observability_tool(
            &pid,
            "change_data_security_issue",
            &args_map(json!({
                "dataSecurityIssueId": ds_issue,
                "change": "accept-risk",
                "acceptedUntil": "2020-01-01"
            })),
        )
        .await
        .is_err());
    exec.execute_observability_tool(
        &pid,
        "change_data_security_issue",
        &args_map(json!({
            "dataSecurityIssueId": ds_issue,
            "change": "accept-risk",
            "reason": "Scheduled migration"
        })),
    )
    .await?;
    exec.execute_observability_tool(
        &pid,
        "change_data_security_issue",
        &args_map(json!({
            "dataSecurityIssueId": ds_issue,
            "change": "assign",
            "assignee": "SecOps"
        })),
    )
    .await?;
    let (issue_status, assigned_team): (String, Option<Uuid>) = sqlx::query_as(
        r#"SELECT status, "assignedToTeamId" FROM "DataSecurityIssue" WHERE "_id" = $1"#,
    )
    .bind(ds_issue)
    .fetch_one(&pool)
    .await?;
    assert_eq!(issue_status, "Accepted");
    assert_eq!(assigned_team, Some(team_id));

    // 7. set_data_store_owners (add user + team, then remove user)
    let own_add = exec
        .execute_observability_tool(
            &pid,
            "set_data_store_owners",
            &args_map(json!({
                "dataStoreId": cloud_store,
                "add": ["Alice Ops", "SecOps"]
            })),
        )
        .await?;
    let own_add_json: Value = serde_json::from_str(&own_add.text)?;
    assert_eq!(own_add_json["added"].as_array().map(Vec::len), Some(2));
    exec.execute_observability_tool(
        &pid,
        "set_data_store_owners",
        &args_map(json!({
            "dataStoreId": cloud_store,
            "remove": ["alice-ops@example.test"]
        })),
    )
    .await?;
    let active_user_owners: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataStoreOwnerUser" WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(cloud_store).fetch_one(&pool).await?;
    assert_eq!(active_user_owners, 0);

    // 8. save_data_security_rule (residency + owner + label)
    let r1 = exec
        .execute_observability_tool(
            &pid,
            "save_data_security_rule",
            &args_map(json!({
                "kind": "residency",
                "name": "EU Only",
                "allowedRegions": ["eu-west-1"]
            })),
        )
        .await?;
    assert!(r1.text.contains("ruleId"));
    let r2 = exec
        .execute_observability_tool(
            &pid,
            "save_data_security_rule",
            &args_map(json!({
                "kind": "owner",
                "name": "SecOps owns prod",
                "nameRegexPattern": "^prod-",
                "owners": ["SecOps"]
            })),
        )
        .await?;
    assert!(r2.text.contains("ruleId"));
    let r3 = exec
        .execute_observability_tool(
            &pid,
            "save_data_security_rule",
            &args_map(json!({
                "kind": "label",
                "name": "Tag PII",
                "nameRegexPattern": "customer",
                "labelsToAdd": ["PII"]
            })),
        )
        .await?;
    assert!(r3.text.contains("ruleId"));

    // 9. respond_on_data_store (refuses store with no cloud connection, succeeds on cloud_store)
    assert!(exec
        .execute_observability_tool(
            &pid,
            "respond_on_data_store",
            &args_map(json!({ "dataStoreId": log_store, "action": "block-public-access" })),
        )
        .await
        .is_err());
    let resp = exec
        .execute_observability_tool(
            &pid,
            "respond_on_data_store",
            &args_map(json!({
                "dataStoreId": cloud_store,
                "action": "block-public-access",
                "dataSecurityIssueId": ds_issue
            })),
        )
        .await?;
    assert!(
        resp.text
            .contains("Executed block-public-access on customer-s3"),
        "{}",
        resp.text
    );

    // 10. fix_data_security_issue_with_ai creates deduplicated CodeFix AIRun & links codeFixTaskId
    let fix1 = exec
        .execute_observability_tool(
            &pid,
            "fix_data_security_issue_with_ai",
            &args_map(json!({ "dataSecurityIssueId": ds_issue, "codeRepositoryId": gh_repo })),
        )
        .await?;
    let fix1_json: Value = serde_json::from_str(&fix1.text)?;
    assert_eq!(fix1_json["status"], "Queued");
    let fix2 = exec
        .execute_observability_tool(
            &pid,
            "fix_data_security_issue_with_ai",
            &args_map(json!({ "dataSecurityIssueId": ds_issue, "codeRepositoryId": gh_repo })),
        )
        .await?;
    let fix2_json: Value = serde_json::from_str(&fix2.text)?;
    assert_eq!(fix2_json["status"], "AlreadyQueued");
    assert_eq!(fix2_json["runId"], fix1_json["runId"]);

    // 11. decide_data_security_proposal (refuses AddDataType approve & wrong fingerprint; approves valid)
    assert!(exec
        .execute_observability_tool(
            &pid,
            "decide_data_security_proposal",
            &args_map(json!({ "dataSecurityAiProposalId": prop_dt, "decision": "approve" })),
        )
        .await
        .is_err());
    assert!(exec
        .execute_observability_tool(
            &pid,
            "decide_data_security_proposal",
            &args_map(json!({
                "dataSecurityAiProposalId": prop_ok,
                "decision": "approve",
                "expectedPlanFingerprint": "wrong-fp"
            })),
        )
        .await
        .is_err());
    let approved = exec
        .execute_observability_tool(
            &pid,
            "decide_data_security_proposal",
            &args_map(json!({
                "dataSecurityAiProposalId": prop_ok,
                "decision": "approve",
                "expectedPlanFingerprint": "fp-123"
            })),
        )
        .await?;
    assert!(
        approved.text.contains("\"status\":\"Applied\""),
        "{}",
        approved.text
    );

    // 12 & 13. open_code_pull_request + commit_code_to_branch (enforces default branch & traversal)
    assert!(exec
        .execute_observability_tool(
            &pid,
            "commit_code_to_branch",
            &args_map(json!({
                "repositoryId": gh_repo,
                "branchName": "main",
                "changes": [{ "filePath": "src/a.rs", "content": "fn a() {}" }]
            })),
        )
        .await
        .is_err());
    assert!(exec
        .execute_observability_tool(
            &pid,
            "open_code_pull_request",
            &args_map(json!({
                "repositoryId": gh_repo,
                "title": "Bad traversal",
                "changes": [{ "filePath": "../etc/passwd", "content": "nope" }]
            })),
        )
        .await
        .is_err());
    assert!(exec
        .execute_observability_tool(
            &pid,
            "open_code_pull_request",
            &args_map(json!({
                "repositoryId": git_repo,
                "title": "Bare git",
                "changes": [{ "filePath": "src/a.rs", "content": "fn a() {}" }]
            })),
        )
        .await
        .is_err());
    let pr = exec
        .execute_observability_tool(
            &pid,
            "open_code_pull_request",
            &args_map(json!({
                "repositoryId": gh_repo,
                "title": "Fix nil check",
                "changes": [{ "filePath": "src/checkout.rs", "content": "pub fn ok() {}" }]
            })),
        )
        .await?;
    assert!(
        pr.text.contains("github.com/acme/backend/pull/42"),
        "{}",
        pr.text
    );
    let commit = exec
        .execute_observability_tool(
            &pid,
            "commit_code_to_branch",
            &args_map(json!({
                "repositoryId": gh_repo,
                "branchName": "oneuptime-ai/fix-42",
                "changes": [{ "filePath": "src/checkout.rs", "content": "pub fn ok2() {}" }]
            })),
        )
        .await?;
    assert!(commit.text.contains("deadbeef0001"), "{}", commit.text);

    // 14. update_workflow validates draft & persists through PgService
    assert!(exec
        .execute_observability_tool(
            &pid,
            "update_workflow",
            &args_map(json!({ "workflowId": wf_id, "steps": [], "connections": [] })),
        )
        .await
        .is_err());
    let wf_upd = exec
        .execute_observability_tool(
            &pid,
            "update_workflow",
            &args_map(json!({
                "workflowId": wf_id,
                "name": "Updated Workflow",
                "description": "After",
                "steps": [
                    { "id": "start", "componentId": "manual" },
                    { "id": "note", "componentId": "log", "arguments": { "value": "ok" } }
                ],
                "connections": [{ "from": "start", "to": "note" }]
            })),
        )
        .await?;
    assert!(wf_upd.text.contains("Updated Workflow"), "{}", wf_upd.text);
    let stored_wf_name: String =
        sqlx::query_scalar(r#"SELECT name FROM "Workflow" WHERE "_id" = $1"#)
            .bind(wf_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored_wf_name, "Updated Workflow");
    // Of its name alone too, a change Ask AI makes for somebody is said to be Ask AI's.
    exec.execute_observability_tool(
        &pid,
        "update_workflow",
        &args_map(json!({ "workflowId": wf_id, "name": "Renamed Workflow" })),
    )
    .await?;
    assert_eq!(*whose_change.0.lock(), [Some(WriteSource::AskAi); 2]);
    Ok(())
}
