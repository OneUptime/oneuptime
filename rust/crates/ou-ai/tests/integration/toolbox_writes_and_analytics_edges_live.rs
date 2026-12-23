//! Live PostgreSQL + ClickHouse + mock-backend behavioral tests covering the remaining
//! `#16196` toolbox modules:
//! - `toolbox/data_security_writes.rs` (`run_security_playbook`, `scrub_data_security_finding`,
//!   `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`,
//!   `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`,
//!   `decide_data_security_proposal`)
//! - `toolbox/data_obs_and_rules.rs` (`get_data_table_freshness`, `get_data_table_lineage`,
//!   `draft_data_security_rule`, `search_docs`, `read_docs`, `find_dashboard_page`)
//! - `toolbox/rollback_and_code_writes.rs` (`roll_back_change`, `open_code_pull_request`,
//!   `commit_code_to_branch`, `update_workflow`)
//! - `toolbox/backends.rs` (`HttpClickHouseQueryClient`, `enqueue_kubectl_job`,
//!   `enqueue_resource_command_job`, `test_resource_ai_access`)
//! - `toolbox/clickhouse_analytics.rs` & `toolbox/clickhouse_tools.rs` (profiles, security events,
//!   baseline anomaly, metrics/traces/logs/threat intel/feature flag impact).

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::docs_tool_reads::{
    DocsPage, DocsSearchHit, DocsSection, DocsToolReader, DOCS_UNAVAILABLE_MESSAGE,
    MAX_DOCS_READ_CHARS,
};
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::{AiPipelineStore, CodeFixClaimer, CodeWorkerKind, PgAiPipelinesStore};
use ou_ai::telemetry_read_scope::TelemetryScope;
use ou_ai::toolbox::{
    enqueue_kubectl_job, enqueue_resource_command_job, test_resource_ai_access,
    ApproveDataSecurityProposalRequest, BranchCommitResult, ClickHouseQueryClient,
    CodeWriteBackend, CommitToBranchRequest, DataSecurityProposalBackend,
    DataSecurityProposalDecisionResult, DataStoreResponseBackend, DataStoreResponseRequest,
    DataStoreResponseResult, DismissDataSecurityProposalRequest, EnqueueKubectlJobRequest,
    EnqueueResourceCommandJobRequest, HttpClickHouseQueryClient, OpenPullRequestRequest,
    OpenedPullRequestResult, PgClickHouseToolExecutor, ToolCallerContext,
};
use ou_ai::usage::AiUsage;
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn seed_ready_code_tasks(
    pool: &sqlx::PgPool,
    service: &Arc<PgService>,
    project_id: Uuid,
) -> Result<Arc<CodeTaskApiState>, Box<dyn std::error::Error>> {
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(service)));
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
        Arc::new(InMemoryAuthResolver::new("jwt-ds-edges")),
        Arc::clone(service),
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
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ($1, 1, NULL, 'Global Runner', $2, 'test-key', TRUE, FALSE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_id)
    .bind(format!("runner-{}", runner_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "gitHubAppInstallationId" = 'inst-1', "useGlobalRunners" = TRUE WHERE "_id" = $1"#,
    )
        .bind(project_id)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "gitHubAppInstallationId" = 'inst-1' WHERE "projectId" = $1 AND "repositoryHostedAt" = 'GitHub'"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(code_tasks)
}

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        user_tenant_access_permission: HashMap::from([(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    }
}

fn empty_viewer_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        user_tenant_access_permission: HashMap::from([(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![],
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    }
}

async fn run_tool(
    exec: &PgClickHouseToolExecutor,
    name: &str,
    args: Value,
) -> ToolExecutionOutcome {
    let map: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
    match exec.execute_observability_tool("", name, &map).await {
        Ok(outcome) => outcome,
        Err(err) => ToolExecutionOutcome {
            success: false,
            text: String::new(),
            row_count: None,
            error_message: Some(err),
        },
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
struct MockDataStoreResponder {
    seen: Mutex<Vec<DataStoreResponseRequest>>,
}

#[async_trait]
impl DataStoreResponseBackend for MockDataStoreResponder {
    async fn execute_response(
        &self,
        request: DataStoreResponseRequest,
    ) -> Result<DataStoreResponseResult, String> {
        let action = request.action.clone();
        let name = request.data_store_name.clone();
        if let Ok(mut guard) = self.seen.lock() {
            guard.push(request);
        }
        Ok(DataStoreResponseResult {
            action: action.clone(),
            summary: format!("Applied {action} on {name}"),
            undo_instructions: Some(format!("Revert {action} in cloud console")),
        })
    }
}

#[derive(Debug)]
struct MockCodeWriter;

#[async_trait]
impl CodeWriteBackend for MockCodeWriter {
    async fn open_pull_request(
        &self,
        request: OpenPullRequestRequest,
    ) -> Result<OpenedPullRequestResult, String> {
        Ok(OpenedPullRequestResult {
            pull_request_number: 42,
            pull_request_url: format!(
                "https://github.com/{}/{}/pull/42",
                request.organization_name, request.repository_name
            ),
            branch_name: "ai/fix-42".to_string(),
            commit_sha: "abc123def456".to_string(),
        })
    }

    async fn commit_to_branch(
        &self,
        request: CommitToBranchRequest,
    ) -> Result<BranchCommitResult, String> {
        Ok(BranchCommitResult {
            branch_name: request.branch_name,
            commit_sha: "def456789012".to_string(),
            commit_url: Some(format!(
                "https://github.com/{}/{}/commit/def456789012",
                request.organization_name, request.repository_name
            )),
        })
    }
}

#[derive(Debug)]
struct MockDocsReader;

#[async_trait]
impl DocsToolReader for MockDocsReader {
    async fn search(&self, _query: &str, _language: &str, _limit: usize) -> Vec<DocsSearchHit> {
        vec![DocsSearchHit {
            page: "monitor/website-monitor".to_string(),
            title: "Website Monitor".to_string(),
            group: "Monitoring".to_string(),
            section: Some(DocsSection {
                title: "Alerts".to_string(),
                anchor: "alerts".to_string(),
            }),
            summary: "How to configure website monitors.".to_string(),
            language: "en".to_string(),
        }]
    }

    async fn read_page(&self, page: &str, _language: &str) -> Option<DocsPage> {
        match page {
            "monitor/website-monitor" => Some(DocsPage {
                page: page.to_string(),
                title: "Website Monitor".to_string(),
                group: "Monitoring".to_string(),
                language: "en".to_string(),
                sections: vec![DocsSection {
                    title: "Alerts".to_string(),
                    anchor: "alerts".to_string(),
                }],
                markdown: "# Website Monitor\n\nIntro paragraph.\n\n## Alerts\n\nConfigure alert criteria here.\n".to_string(),
            }),
            "huge/page" => Some(DocsPage {
                page: page.to_string(),
                title: "Huge Page".to_string(),
                group: "Reference".to_string(),
                language: "en".to_string(),
                sections: vec![],
                markdown: "A".repeat(MAX_DOCS_READ_CHARS + 500),
            }),
            _ => None,
        }
    }
}

type ChQueryHandler = Arc<dyn Fn(&str) -> Result<Vec<Value>, String> + Send + Sync>;

struct ScriptedChClient {
    handler: ChQueryHandler,
}

impl std::fmt::Debug for ScriptedChClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedChClient").finish_non_exhaustive()
    }
}

#[async_trait]
impl ClickHouseQueryClient for ScriptedChClient {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        (self.handler)(sql)
    }
}

#[tokio::test]
async fn toolbox_data_security_writes_full_lifecycle_live_pg() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let cloud_account_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();

    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'DS Writes', 'ds-writes')"#)
        .bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isBlocked", "isCompanyPhoneNumberAddedByAdmin", "isDisabled", "isMasterAdmin", "isPasswordGenerated", "twoFactorAuthEnabled") VALUES ($1, 1, 'alice@example.com', 'Alice Admin', 'alice-admin', FALSE, FALSE, FALSE, FALSE, FALSE, FALSE)"#)
        .bind(user_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Platform', 'platform')"#)
        .bind(team_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "teamId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, TRUE)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(user_id).bind(team_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "isArchived") VALUES ($1, 1, $2, 'Sensitive', 'sensitive', '#ef4444', FALSE)"#)
        .bind(label_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceColor") VALUES ($1, 1, $2, 'checkout', 'checkout', '#3b82f6')"#)
        .bind(service_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "environment", "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled") VALUES ($1, 1, $2, 'prod-aws', 'AWS', '123456789012', 'Production', 'Suggest', TRUE, TRUE)"#)
        .bind(cloud_account_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName") VALUES ($1, 1, $2, 'infra', 'infra', 'acme', 'infra', 'GitHub', 'main')"#)
        .bind(repo_id).bind(project_id).execute(&pool).await?;

    let prio_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    let pb_disabled = Uuid::new_v4();
    let pb_enabled = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1)"#)
        .bind(prio_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus") VALUES ($1, 1, $2, 'Open', 'open', '#3b82f6', 1, TRUE, FALSE, FALSE, FALSE)"#)
        .bind(status_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCasePriorityId", "securityCaseStatusId", "detectionCount") VALUES ($1, 1, $2, 'Suspicious bucket', $3, $4, 1)"#)
        .bind(case_id).bind(project_id).bind(prio_id).bind(status_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "SecurityPlaybook" ("_id", "version", "projectId", "name", "isEnabled", "runCount", "trigger") VALUES ($1, 1, $2, 'Off PB', FALSE, 0, 'Manual'), ($3, 1, $2, 'On PB', TRUE, 0, 'Manual')"#)
        .bind(pb_disabled).bind(project_id).bind(pb_enabled).execute(&pool).await?;

    let pg_store = Uuid::new_v4();
    let trace_store = Uuid::new_v4();
    let log_store = Uuid::new_v4();
    let cloud_store = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "storeKey", "name", "kind", "environment", "exposure", "sensitivity", "findingCount", "openIssueCount", "riskScore", "isAiData", "isArchived", "isContentScanEnabled", "isPublicByDesign", "isTableHealthEnabled", "serviceId", "cloudAccountId") VALUES
        ($1, 1, $5, 'pg-main', 'pg-main', 'PostgreSQL', 'Production', 'Internal', 'Confidential', 0, 0, 10, FALSE, FALSE, TRUE, FALSE, TRUE, NULL, NULL),
        ($2, 1, $5, 'otel-traces', 'otel-traces', 'TraceTelemetry', 'Production', 'Internal', 'Confidential', 0, 0, 10, FALSE, FALSE, TRUE, FALSE, TRUE, $6, NULL),
        ($3, 1, $5, 'otel-logs', 'otel-logs', 'LogTelemetry', 'Production', 'Internal', 'Confidential', 0, 0, 10, FALSE, FALSE, TRUE, FALSE, TRUE, $6, NULL),
        ($4, 1, $5, 's3-prod', 's3-prod', 'AwsS3', 'Production', 'Public', 'Restricted', 0, 1, 90, FALSE, FALSE, TRUE, FALSE, TRUE, NULL, $7)"#)
        .bind(pg_store).bind(trace_store).bind(log_store).bind(cloud_store).bind(project_id).bind(service_id).bind(cloud_account_id)
        .execute(&pool).await?;

    let finding_pg = Uuid::new_v4();
    let finding_trace_email = Uuid::new_v4();
    let finding_log_secret = Uuid::new_v4();
    let finding_peer = Uuid::new_v4();
    let extra_types = [
        ("credit_card", "span.attribute.cc"),
        ("ssn", "span.attribute.ssn"),
        ("phone", "span.attribute.phone"),
        ("ip_address", "span.attribute.ip"),
        ("postal_code", "span.attribute.zip"),
        ("geo_coord", "span.attribute.lat"),
        ("custom_blob", "span.attribute.blob"),
    ];
    sqlx::query(r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName", "location", "confidence", "distinctValues", "matchCount", "matchPercent", "testValueCount", "valueCount", "isAiSuggested", "isConfirmed", "isConfirmedByAi", "isFoundByModel", "isFoundByName", "isFreeText", "isNameHinted", "isScrubbed", "isSuppressed") VALUES
        ($1, 1, $5, $6, 'fk-pg', 'email', 'Email', 'users.email', 'High', 10, 10, 100, 0, 10, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE),
        ($2, 1, $5, $7, 'fk-tr', 'email', 'Email', 'span.attribute.user_email', 'High', 10, 10, 100, 0, 10, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE),
        ($3, 1, $5, $8, 'fk-lg', 'api_secret', 'API Secret', 'log.attribute.token', 'High', 5, 5, 100, 0, 5, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE),
        ($4, 1, $5, $8, 'fk-peer', 'api_secret', 'API Secret', 'log.attribute.token', 'High', 5, 5, 100, 0, 5, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE)"#)
        .bind(finding_pg).bind(finding_trace_email).bind(finding_log_secret).bind(finding_peer)
        .bind(project_id).bind(pg_store).bind(trace_store).bind(log_store)
        .execute(&pool).await?;
    let mut extra_finding_ids = Vec::new();
    for (idx, (dtype, loc)) in extra_types.iter().enumerate() {
        let fid = Uuid::new_v4();
        extra_finding_ids.push(fid);
        sqlx::query(r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "location", "confidence", "distinctValues", "matchCount", "matchPercent", "testValueCount", "valueCount", "isAiSuggested", "isConfirmed", "isConfirmedByAi", "isFoundByModel", "isFoundByName", "isFreeText", "isNameHinted", "isScrubbed", "isSuppressed") VALUES ($1, 1, $2, $3, $4, $5, $6, 'High', 1, 1, 100, 0, 1, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE)"#)
            .bind(fid).bind(project_id).bind(trace_store).bind(format!("fk-ex-{idx}")).bind(*dtype).bind(*loc)
            .execute(&pool).await?;
    }

    let issue_id = Uuid::new_v4();
    let prop_approve = Uuid::new_v4();
    let prop_add_type = Uuid::new_v4();
    let prop_done = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "checkId", "issueKey", "title", "severity", "status", "riskScore", "reopenCount", "isOwnerNotified") VALUES ($1, 1, $2, $3, 's3-public', 'ik-1', 'Bucket is public', 'Critical', 'Open', 90, 0, FALSE)"#)
        .bind(issue_id).bind(project_id).bind(cloud_store).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "autonomy", "kind", "planFingerprint", "planKey", "riskScore", "safety", "status", "title", "work") VALUES
        ($1, 1, $4, 'AskFirst', 'BlockPublic', 'fp-123', 'pk-1', 80, 'Safe', 'Proposed', 'Block public S3', 'Block public access'),
        ($2, 1, $4, 'AskFirst', 'AddDataType', 'fp-type', 'pk-2', 50, 'Safe', 'Proposed', 'Add custom ID', 'New data type'),
        ($3, 1, $4, 'AskFirst', 'BlockPublic', 'fp-done', 'pk-3', 50, 'Safe', 'Approved', 'Already done', 'Done')"#)
        .bind(prop_approve).bind(prop_add_type).bind(prop_done).bind(project_id)
        .execute(&pool).await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let code_tasks = seed_ready_code_tasks(&pool, &pg_service, project_id).await?;
    let responder = Arc::new(MockDataStoreResponder {
        seen: Mutex::new(Vec::new()),
    });
    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(pg_service.clone(), owner_props(project_id, user_id))
    .with_data_store_responder(responder.clone())
    .with_data_security_proposal_backend(Arc::new(MockDataSecurityProposalBackend))
    .with_code_tasks(code_tasks);

    // 1. run_security_playbook
    assert!(
        !run_tool(&exec, "run_security_playbook", json!({}))
            .await
            .success
    );
    let r = run_tool(
        &exec,
        "run_security_playbook",
        json!({ "securityCaseId": case_id, "securityPlaybookId": pb_disabled }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("turned off")
    );
    let r = run_tool(
        &exec,
        "run_security_playbook",
        json!({ "securityCaseId": case_id, "securityPlaybookId": pb_enabled }),
    )
    .await;
    assert!(
        r.success,
        "run_security_playbook failed: {:?}",
        r.error_message
    );
    assert!(r.text.contains("Queued"));

    // 2. scrub_data_security_finding
    let r = run_tool(
        &exec,
        "scrub_data_security_finding",
        json!({ "dataStoreFindingId": finding_pg }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("only apply to telemetry")
    );
    let r = run_tool(
        &exec,
        "scrub_data_security_finding",
        json!({ "dataStoreFindingId": finding_trace_email }),
    )
    .await;
    assert!(
        r.success && r.text.contains("TraceScrubRule") && r.text.contains("email"),
        "trace scrub: {:?}",
        r.error_message
    );
    let r = run_tool(
        &exec,
        "scrub_data_security_finding",
        json!({ "dataStoreFindingId": finding_log_secret }),
    )
    .await;
    assert!(
        r.success && r.text.contains("LogScrubRule") && r.text.contains("sensitiveKeys"),
        "log scrub: {:?}",
        r.error_message
    );
    for fid in extra_finding_ids {
        let r = run_tool(
            &exec,
            "scrub_data_security_finding",
            json!({ "dataStoreFindingId": fid }),
        )
        .await;
        assert!(r.success, "extra scrub failed: {:?}", r.error_message);
    }

    // 3. judge_data_security_finding
    assert!(
        !run_tool(
            &exec,
            "judge_data_security_finding",
            json!({ "dataStoreFindingId": finding_log_secret, "decision": "bogus" })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "judge_data_security_finding",
            json!({ "dataStoreFindingId": finding_log_secret, "decision": "not-sensitive" })
        )
        .await
        .success
    );
    let r = run_tool(&exec, "judge_data_security_finding", json!({ "dataStoreFindingId": finding_log_secret, "decision": "confirm", "alsoSimilar": true })).await;
    assert!(
        r.success && r.text.contains("\"similarUpdated\":1"),
        "judge confirm: {:?}",
        r.error_message
    );
    let r = run_tool(&exec, "judge_data_security_finding", json!({ "dataStoreFindingId": finding_log_secret, "decision": "not-sensitive", "reason": "Synthetic test key", "alsoSimilar": true })).await;
    assert!(r.success, "judge suppress: {:?}", r.error_message);

    // 4. change_data_security_issue
    assert!(!run_tool(&exec, "change_data_security_issue", json!({ "dataSecurityIssueId": issue_id, "change": "accept-risk", "acceptedUntil": "2020-01-01" })).await.success);
    assert!(!run_tool(&exec, "change_data_security_issue", json!({ "dataSecurityIssueId": issue_id, "change": "accept-risk", "acceptedUntil": "2099-01-01" })).await.success);
    assert!(!run_tool(&exec, "change_data_security_issue", json!({ "dataSecurityIssueId": issue_id, "change": "accept-risk", "acceptedUntil": "not-a-date" })).await.success);
    let future_date = (Utc::now() + ChronoDuration::days(30))
        .format("%Y-%m-%d")
        .to_string();
    assert!(run_tool(&exec, "change_data_security_issue", json!({ "dataSecurityIssueId": issue_id, "change": "accept-risk", "acceptedUntil": future_date, "reason": "Planned migration" })).await.success);
    let future_iso = (Utc::now() + ChronoDuration::days(15)).to_rfc3339();
    assert!(run_tool(&exec, "change_data_security_issue", json!({ "dataSecurityIssueId": issue_id, "change": "accept-risk", "acceptedUntil": future_iso })).await.success);
    assert!(
        run_tool(
            &exec,
            "change_data_security_issue",
            json!({ "dataSecurityIssueId": issue_id, "change": "accept-risk" })
        )
        .await
        .success
    );
    assert!(run_tool(&exec, "change_data_security_issue", json!({ "dataSecurityIssueId": issue_id, "change": "not-an-issue", "reason": "Public docs bucket" })).await.success);
    assert!(
        run_tool(
            &exec,
            "change_data_security_issue",
            json!({ "dataSecurityIssueId": issue_id, "change": "reopen" })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "change_data_security_issue",
            json!({ "dataSecurityIssueId": issue_id, "change": "assign" })
        )
        .await
        .success
    );
    assert!(!run_tool(&exec, "change_data_security_issue", json!({ "dataSecurityIssueId": issue_id, "change": "assign", "assignee": "nobody@example.com" })).await.success);
    assert!(run_tool(&exec, "change_data_security_issue", json!({ "dataSecurityIssueId": issue_id, "change": "assign", "assignee": "alice@example.com" })).await.success);
    assert!(
        run_tool(
            &exec,
            "change_data_security_issue",
            json!({ "dataSecurityIssueId": issue_id, "change": "assign", "assignee": "Platform" })
        )
        .await
        .success
    );
    assert!(
        run_tool(
            &exec,
            "change_data_security_issue",
            json!({ "dataSecurityIssueId": issue_id, "change": "unassign" })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "change_data_security_issue",
            json!({ "dataSecurityIssueId": issue_id, "change": "invalid-op" })
        )
        .await
        .success
    );

    // 5. set_data_store_owners
    assert!(
        !run_tool(
            &exec,
            "set_data_store_owners",
            json!({ "dataStoreId": cloud_store })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "set_data_store_owners",
            json!({ "dataStoreId": cloud_store, "add": ["Ghost User"] })
        )
        .await
        .success
    );
    let r = run_tool(
        &exec,
        "set_data_store_owners",
        json!({ "dataStoreId": cloud_store, "add": ["Alice Admin", "Platform", "Ghost"] }),
    )
    .await;
    assert!(
        r.success
            && r.text.contains("Alice Admin")
            && r.text.contains("Platform")
            && r.text.contains("Ghost"),
        "owners add: {:?}",
        r.error_message
    );
    let r = run_tool(
        &exec,
        "set_data_store_owners",
        json!({ "dataStoreId": cloud_store, "remove": [user_id.to_string(), team_id.to_string()] }),
    )
    .await;
    assert!(r.success, "owners remove: {:?}", r.error_message);

    // 6. save_data_security_rule
    assert!(
        !run_tool(
            &exec,
            "save_data_security_rule",
            json!({ "kind": "residency", "name": "Bad" })
        )
        .await
        .success
    );
    assert!(
        run_tool(
            &exec,
            "save_data_security_rule",
            json!({
                "kind": "residency",
                "name": "EU PII Residency",
                "description": "Keep PII in EU",
                "allowedRegions": ["eu-west-1"],
                "dataCategories": ["Personal"],
                "subjectCountries": ["EU"]
            })
        )
        .await
        .success
    );
    assert!(!run_tool(&exec, "save_data_security_rule", json!({ "kind": "owner", "name": "Bad Re", "nameRegexPattern": "[unclosed", "owners": ["Platform"] })).await.success);
    assert!(
        !run_tool(
            &exec,
            "save_data_security_rule",
            json!({ "kind": "owner", "name": "No Owners", "owners": ["Ghost"] })
        )
        .await
        .success
    );
    assert!(
        run_tool(
            &exec,
            "save_data_security_rule",
            json!({
                "kind": "owner",
                "name": "Platform Owner Rule",
                "nameRegexPattern": "^s3-",
                "descriptionRegexPattern": "prod",
                "cloudTagPattern": "env=prod",
                "matchLabels": ["Sensitive"],
                "owners": ["Alice Admin", "Platform"]
            })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "save_data_security_rule",
            json!({ "kind": "label", "name": "No Labels", "labelsToAdd": ["MissingLabel"] })
        )
        .await
        .success
    );
    assert!(
        run_tool(
            &exec,
            "save_data_security_rule",
            json!({
                "kind": "label",
                "name": "Tag Sensitive",
                "nameRegexPattern": "^s3-",
                "descriptionRegexPattern": "prod",
                "cloudTagPattern": "env=prod",
                "matchLabels": ["Sensitive"],
                "labelsToAdd": ["Sensitive"]
            })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "save_data_security_rule",
            json!({ "kind": "other", "name": "Invalid" })
        )
        .await
        .success
    );

    // 7. respond_on_data_store
    assert!(
        !run_tool(
            &exec,
            "respond_on_data_store",
            json!({ "dataStoreId": cloud_store, "action": "delete-everything" })
        )
        .await
        .success
    );
    let r = run_tool(
        &exec,
        "respond_on_data_store",
        json!({ "dataStoreId": pg_store, "action": "block-public-access" }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("no connected cloud account")
    );

    let unwired_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(pg_service.clone(), owner_props(project_id, user_id));
    let r = run_tool(
        &unwired_exec,
        "respond_on_data_store",
        json!({ "dataStoreId": cloud_store, "action": "block-public-access" }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("no cloud response backend")
    );

    let r = run_tool(&exec, "respond_on_data_store", json!({ "dataStoreId": cloud_store, "action": "block_public_access", "dataSecurityIssueId": issue_id })).await;
    assert!(
        r.success && r.text.contains("Applied block-public-access"),
        "respond: {:?}",
        r.error_message
    );
    assert_eq!(responder.seen.lock().map(|g| g.len()).unwrap_or(0), 1);

    // 8. fix_data_security_issue_with_ai
    let r1 = run_tool(
        &exec,
        "fix_data_security_issue_with_ai",
        json!({ "dataSecurityIssueId": issue_id }),
    )
    .await;
    assert!(
        r1.success && r1.text.contains("\"status\":\"Queued\""),
        "ai fix 1: {:?}",
        r1.error_message
    );
    let r2 = run_tool(
        &exec,
        "fix_data_security_issue_with_ai",
        json!({ "dataSecurityIssueId": issue_id }),
    )
    .await;
    assert!(
        r2.success && r2.text.contains("\"status\":\"AlreadyQueued\""),
        "ai fix 2: {:?}",
        r2.error_message
    );

    // 9. decide_data_security_proposal
    assert!(
        !run_tool(
            &exec,
            "decide_data_security_proposal",
            json!({ "dataSecurityAiProposalId": prop_approve, "decision": "maybe" })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "decide_data_security_proposal",
            json!({ "dataSecurityAiProposalId": prop_done, "decision": "approve" })
        )
        .await
        .success
    );
    let r = run_tool(
        &exec,
        "decide_data_security_proposal",
        json!({ "dataSecurityAiProposalId": prop_add_type, "decision": "approve" }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("Data Types")
    );
    let r = run_tool(
        &exec,
        "decide_data_security_proposal",
        json!({ "dataSecurityAiProposalId": prop_add_type, "decision": "dismiss" }),
    )
    .await;
    assert!(r.success, "dismiss AddDataType: {:?}", r.error_message);
    let r = run_tool(&exec, "decide_data_security_proposal", json!({ "dataSecurityAiProposalId": prop_approve, "decision": "approve", "expectedPlanFingerprint": "wrong-fp" })).await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("changed since it was shown")
    );
    let r = run_tool(&exec, "decide_data_security_proposal", json!({ "dataSecurityAiProposalId": prop_approve, "decision": "approve", "expectedPlanFingerprint": "fp-123" })).await;
    assert!(
        r.success && r.text.contains("\"status\":\"Applied\""),
        "approve proposal: {:?}",
        r.error_message
    );
    Ok(())
}

#[tokio::test]
async fn toolbox_data_obs_rules_docs_and_rollback_code_workflow_live_pg_ch() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let store_eu = Uuid::new_v4();
    let store_us = Uuid::new_v4();
    let store_pub = Uuid::new_v4();
    let alert_state_open = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();

    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Obs Rollback', 'obs-rollback')"#)
        .bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isBlocked", "isCompanyPhoneNumberAddedByAdmin", "isDisabled", "isMasterAdmin", "isPasswordGenerated", "twoFactorAuthEnabled") VALUES ($1, 1, 'bob@example.com', 'Bob Ops', 'bob-ops', FALSE, FALSE, FALSE, FALSE, FALSE, FALSE)"#)
        .bind(user_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'DataEng', 'dataeng')"#)
        .bind(team_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "teamId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, TRUE)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(user_id).bind(team_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "isArchived") VALUES ($1, 1, $2, 'PII', 'pii', '#ef4444', FALSE)"#)
        .bind(label_id).bind(project_id).execute(&pool).await?;

    sqlx::query(r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "storeKey", "name", "description", "kind", "region", "environment", "exposure", "sensitivity", "dataCategories", "subjectCountries", "cloudTags", "findingCount", "openIssueCount", "riskScore", "isAiData", "isArchived", "isContentScanEnabled", "isPublicByDesign", "isTableHealthEnabled") VALUES
        ($1, 1, $4, 'eu-db', 'prod_orders_eu', 'Customer billing prod', 'PostgreSQL', 'eu-west-1', 'Production', 'Internal', 'Confidential', '["Personal","Financial"]'::jsonb, '["EU"]'::jsonb, '{"env":"prod"}'::jsonb, 0, 0, 10, FALSE, FALSE, TRUE, FALSE, TRUE),
        ($2, 1, $4, 'us-db', 'prod_orders_us', 'Customer health prod', 'PostgreSQL', 'us-east-1', 'Production', 'Internal', 'Confidential', '["Personal","Health"]'::jsonb, '["EU"]'::jsonb, '{"env":"prod"}'::jsonb, 0, 0, 10, FALSE, FALSE, TRUE, FALSE, TRUE),
        ($3, 1, $4, 'pub-db', 'public_catalog', 'Public catalog', 'PostgreSQL', 'us-west-2', 'Production', 'Public', 'Public', '["Personal"]'::jsonb, '["EU"]'::jsonb, '{}'::jsonb, 0, 0, 0, FALSE, FALSE, TRUE, TRUE, TRUE)"#)
        .bind(store_eu).bind(store_us).bind(store_pub).bind(project_id)
        .execute(&pool).await?;

    let asset_up = Uuid::new_v4();
    let asset_mid = Uuid::new_v4();
    let asset_down = Uuid::new_v4();
    let asset_learn = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let now = Utc::now();
    let past = now - ChronoDuration::hours(2);
    sqlx::query(r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "assetKind", "name", "schemaName", "dataStoreName", "dataStoreKind", "isDropped", "droppedAt", "lastChangedAt", "lastCollectedAt", "lateAt", "updateIntervalInSeconds", "rowCount") VALUES
        ($1, 1, $5, $6, 'wh.raw_events', 'Table', 'raw_events', 'raw', 'eu-db', 'PostgreSQL', TRUE, $7, $7, $7, NULL, 3600, 100),
        ($2, 1, $5, $6, 'wh.stg_orders', 'Table', 'stg_orders', 'analytics', 'eu-db', 'PostgreSQL', FALSE, NULL, $7, $8, $7, 3600, 500),
        ($3, 1, $5, $6, 'wh.mart_revenue', 'Table', 'mart_revenue', NULL, 'eu-db', 'PostgreSQL', FALSE, NULL, $8, $8, NULL, 3600, 50),
        ($4, 1, $5, $6, '', 'Table', 'new_table', NULL, 'eu-db', 'PostgreSQL', FALSE, NULL, NULL, NULL, NULL, NULL, NULL)"#)
        .bind(asset_up).bind(asset_mid).bind(asset_down).bind(asset_learn)
        .bind(project_id).bind(store_eu).bind(past).bind(now)
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "pipelineKey", "jobNamespace", "jobName", "lastRunState", "lastRunEndedAt", "lastErrorMessage", "circuitBreakerStopsOnLateTables") VALUES ($1, 1, $2, 'dbt-orders', 'dbt', 'build_orders', 'Failed', $3, 'timeout', FALSE)"#)
        .bind(pipeline_id).bind(project_id).bind(now).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "DataAssetLineage" ("_id", "version", "projectId", "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "edgeKey", "source", "firstSeenAt", "lastSeenAt") VALUES
        ($1, 1, $3, $4, $5, $7, 'e-1', 'OpenLineage', $8, $8),
        ($2, 1, $3, $5, $6, $7, 'e-2', 'OpenLineage', $8, $8)"#)
        .bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(project_id)
        .bind(asset_up).bind(asset_mid).bind(asset_down).bind(pipeline_id).bind(now)
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataAssetId", "name", "checkType", "intervalInMinutes", "isEnabled", "isManagedByFile", "health", "lastRunStatus", "lastRunAt", "lastRunMessage") VALUES ($1, 1, $2, $3, 'Freshness check', 'Freshness', 60, TRUE, FALSE, 'Failing', 'Failed', $4, '2h late')"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(asset_mid).bind(now).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "isArchived") VALUES ($1, 1, $2, 'Triggered', '#ef4444', 1, TRUE, FALSE, FALSE)"#)
        .bind(alert_state_open).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Critical', 'critical', '#ef4444', 1)"#)
        .bind(alert_sev).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "isOwnerNotifiedOfAlertCreation") VALUES ($1, 1, $2, 'stg_orders is late', $3, $4, FALSE)"#)
        .bind(alert_id).bind(project_id).bind(alert_state_open).bind(alert_sev).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "DataAlert" ("_id", "version", "projectId", "dataAssetId", "alertId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(asset_mid).bind(alert_id).execute(&pool).await?;

    let gh_repo = Uuid::new_v4();
    let git_repo = Uuid::new_v4();
    let wf_id = Uuid::new_v4();
    let cluster_not_ready = Uuid::new_v4();
    let cluster_ready = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName") VALUES
        ($1, 1, $3, 'app-gh', 'app-gh', 'acme', 'app', 'GitHub', 'main'),
        ($2, 1, $3, 'app-git', 'app-git', 'acme', 'bare', 'Git', 'main')"#)
        .bind(gh_repo).bind(git_repo).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "isArchived", "graphRevision", "isWebhookSigningSecretSet", "runAs") VALUES ($1, 1, $2, 'Notify Flow', 'notify-flow', TRUE, FALSE, 1, FALSE, 'Project')"#)
        .bind(wf_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "isArchived", "complianceSummaryDueAt") VALUES
        ($1, 1, $3, 'staging-k8s', 'staging-k8s', 'staging-k8s', 'Disabled', FALSE, FALSE, $4),
        ($2, 1, $3, 'prod-k8s', 'prod-k8s', 'prod-k8s', 'Suggest', TRUE, FALSE, $4)"#)
        .bind(cluster_not_ready).bind(cluster_ready).bind(project_id).bind(now)
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents") VALUES ($1, 1, $2, 'Test LLM', $3, 'OpenAI', TRUE, FALSE, 100)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(format!("llm-{}", Uuid::new_v4().simple()))
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "KubernetesAiAgent" ("_id", "version", "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", "posture") VALUES ($1, 1, $2, $3, 'connected', $4, '{"inCluster":true,"clusterIdentifier":"prod-k8s","allowWrites":true,"writeNamespaces":["prod"],"protectedNamespaces":["kube-system"]}'::jsonb)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(cluster_ready).bind(now)
        .execute(&pool).await?;

    let ch_change_time = (now - ChronoDuration::minutes(20)).to_rfc3339();
    let ch_later_time = (now - ChronoDuration::minutes(5)).to_rfc3339();
    let cluster_not_ready_str = cluster_not_ready.to_string();
    let cluster_ready_str = cluster_ready.to_string();
    let scripted_ch: Arc<dyn ClickHouseQueryClient> = Arc::new(ScriptedChClient {
        handler: Arc::new(move |sql: &str| {
            if sql.contains("_id = 'missing'") {
                return Ok(vec![]);
            }
            if sql.contains("_id = 'bad-row'") {
                return Ok(vec![json!({ "_id": "bad-row", "time": "" })]);
            }
            if sql.contains("_id = 'non-k8s'") {
                return Ok(vec![json!({
                    "_id": "non-k8s",
                    "time": ch_change_time,
                    "eventType": "Deployment",
                    "title": "Plain deploy",
                    "attributes": {}
                })]);
            }
            if sql.contains("_id = 'has-later'") {
                return Ok(vec![json!({
                    "_id": "has-later",
                    "time": ch_change_time,
                    "eventType": "Deployment",
                    "title": "Deploy v1",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster_ready_str,
                        "k8s.namespace.name": "prod",
                        "k8s.deployment.name": "api-has-later",
                        "kubernetes.rollout.revision": "2"
                    }
                })]);
            }
            if sql.contains("_id = 'bad-cluster-uuid'") {
                return Ok(vec![json!({
                    "_id": "bad-cluster-uuid",
                    "time": ch_change_time,
                    "eventType": "Deployment",
                    "title": "Deploy bad cluster",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": "not-a-uuid",
                        "k8s.namespace.name": "prod",
                        "k8s.deployment.name": "api-bad-cid",
                        "kubernetes.rollout.revision": "2"
                    }
                })]);
            }
            if sql.contains("_id = 'not-ready-cluster'") {
                return Ok(vec![json!({
                    "_id": "not-ready-cluster",
                    "time": ch_change_time,
                    "eventType": "Deployment",
                    "title": "Deploy staging",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster_not_ready_str,
                        "k8s.namespace.name": "staging",
                        "k8s.deployment.name": "api-staging",
                        "kubernetes.rollout.revision": "2"
                    }
                })]);
            }
            if sql.contains("_id = 'missing-cluster'") {
                return Ok(vec![json!({
                    "_id": "missing-cluster",
                    "time": ch_change_time,
                    "eventType": "Deployment",
                    "title": "Deploy unknown cluster",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": Uuid::new_v4().to_string(),
                        "k8s.namespace.name": "prod",
                        "k8s.deployment.name": "api-missing-cluster",
                        "kubernetes.rollout.revision": "2"
                    }
                })]);
            }
            if sql.contains("_id = 'protected-ns'") {
                return Ok(vec![json!({
                    "_id": "protected-ns",
                    "time": ch_change_time,
                    "eventType": "Deployment",
                    "title": "Deploy kube-system",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster_ready_str,
                        "k8s.namespace.name": "kube-system",
                        "k8s.deployment.name": "coredns",
                        "kubernetes.rollout.revision": "2"
                    }
                })]);
            }
            if sql.contains("_id = 'ready-change'") {
                return Ok(vec![json!({
                    "_id": "ready-change",
                    "time": ch_change_time,
                    "eventType": "Deployment",
                    "title": "Deploy prod v2",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster_ready_str,
                        "k8s.namespace.name": "prod",
                        "k8s.deployment.name": "api-ready",
                        "kubernetes.rollout.revision": "2"
                    }
                })]);
            }
            if sql.contains("time > parseDateTime64BestEffort") {
                return Ok(vec![json!({
                    "_id": "later-deploy",
                    "time": ch_later_time,
                    "eventType": "Deployment",
                    "title": "Deploy v3",
                    "attributes": {
                        "oneuptime.kubernetes.cluster.id": cluster_ready_str,
                        "k8s.namespace.name": "prod",
                        "k8s.deployment.name": "api-has-later",
                        "kubernetes.rollout.revision": "3"
                    }
                })]);
            }
            Ok(vec![])
        }),
    });

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(scripted_ch.clone()),
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(pg_service.clone(), owner_props(project_id, user_id))
    .with_code_writer(Arc::new(MockCodeWriter));

    // A. Data Observability
    assert!(
        !run_tool(&exec, "get_data_table_freshness", json!({}))
            .await
            .success
    );
    let r = run_tool(
        &exec,
        "get_data_table_freshness",
        json!({ "table": "no_such_table" }),
    )
    .await;
    assert!(r.success && r.text.contains("\"count\":0"));
    for query in [
        asset_mid.to_string(),
        "analytics.stg_orders".to_string(),
        "wh.stg_orders".to_string(),
        "raw_events".to_string(),
        "mart_revenue".to_string(),
        "new_table".to_string(),
    ] {
        let r = run_tool(&exec, "get_data_table_freshness", json!({ "table": query })).await;
        assert!(
            r.success,
            "freshness({query}) failed: {:?}",
            r.error_message
        );
    }
    let lin = run_tool(
        &exec,
        "get_data_table_lineage",
        json!({ "table": "analytics.stg_orders", "depth": 4 }),
    )
    .await;
    assert!(
        lin.success && lin.text.contains("raw.raw_events") && lin.text.contains("wh.mart_revenue")
    );

    let viewer_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    )
    .with_viewer_resource_access(pg_service.clone(), empty_viewer_props(project_id, user_id));
    let vr = run_tool(
        &viewer_exec,
        "get_data_table_freshness",
        json!({ "table": "stg_orders" }),
    )
    .await;
    assert!(vr.success && vr.text.contains("\"count\":0"));

    let owner_viewer_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    )
    .with_viewer_resource_access(pg_service.clone(), owner_props(project_id, user_id));
    let ovr = run_tool(
        &owner_viewer_exec,
        "get_data_table_freshness",
        json!({ "table": "stg_orders" }),
    )
    .await;
    assert!(ovr.success && ovr.text.contains("stg_orders is late"));

    // B. draft_data_security_rule
    assert!(
        !run_tool(&exec, "draft_data_security_rule", json!({}))
            .await
            .success
    );
    assert!(
        !run_tool(
            &exec,
            "draft_data_security_rule",
            json!({ "kind": "unknown" })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "draft_data_security_rule",
            json!({ "kind": "owner", "descriptionRegexPattern": "[bad" })
        )
        .await
        .success
    );
    let d1 = run_tool(
        &exec,
        "draft_data_security_rule",
        json!({ "sentence": "Customer health and payment data in Europe must stay in Europe" }),
    )
    .await;
    assert!(
        d1.success && d1.text.contains("\"breakingCount\":1"),
        "d1={}",
        d1.text
    );
    let d2 = run_tool(&exec, "draft_data_security_rule", json!({ "sentence": "Keep data in the United States", "kind": "residency", "allowedRegions": ["eu-*"] })).await;
    assert!(d2.success);
    let d3 = run_tool(
        &exec,
        "draft_data_security_rule",
        json!({ "sentence": "Stores starting with prod_ are owned by DataEng" }),
    )
    .await;
    assert!(d3.success && d3.text.contains("DataEng"));
    let d4 = run_tool(&exec, "draft_data_security_rule", json!({ "sentence": "Stores matching ^prod_ owned by 'bob@example.com' and 'GhostOwner'", "kind": "owner" })).await;
    assert!(d4.success && d4.text.contains("Bob Ops") && d4.text.contains("GhostOwner"));
    let d5 = run_tool(&exec, "draft_data_security_rule", json!({ "sentence": "Tag stores with PII", "cloudTagPattern": "env", "descriptionRegexPattern": "prod", "matchLabels": ["PII", "MissingLabel"] })).await;
    assert!(d5.success && d5.text.contains("PII") && d5.text.contains("MissingLabel"));
    let d6 = run_tool(
        &exec,
        "draft_data_security_rule",
        json!({ "sentence": "Add label 'PII' to billing stores" }),
    )
    .await;
    assert!(d6.success && d6.text.contains("Label rule"));

    // C. search_docs, read_docs, find_dashboard_page
    let sd_unwired = run_tool(&exec, "search_docs", json!({ "query": "monitor" })).await;
    assert!(sd_unwired.success && sd_unwired.text == DOCS_UNAVAILABLE_MESSAGE);
    let rd_unwired = run_tool(
        &exec,
        "read_docs",
        json!({ "page": "monitor/website-monitor" }),
    )
    .await;
    assert!(rd_unwired.success && rd_unwired.text == DOCS_UNAVAILABLE_MESSAGE);

    let docs_exec = exec.clone().with_docs_tool_reader(Arc::new(MockDocsReader));
    assert!(!run_tool(&docs_exec, "search_docs", json!({})).await.success);
    let sd = run_tool(
        &docs_exec,
        "search_docs",
        json!({ "query": "website", "language": "fr" }),
    )
    .await;
    assert!(sd.success && sd.text.contains("writtenIn") && sd.text.contains("bestSection"));
    assert!(!run_tool(&docs_exec, "read_docs", json!({})).await.success);
    let rd_miss = run_tool(&docs_exec, "read_docs", json!({ "page": "does/not-exist" })).await;
    assert!(rd_miss.success && rd_miss.text.contains("\"found\":false"));
    let rd_sec = run_tool(
        &docs_exec,
        "read_docs",
        json!({ "page": "monitor/website-monitor", "section": "Alerts" }),
    )
    .await;
    assert!(rd_sec.success && rd_sec.text.contains("Configure alert criteria"));
    let rd_bad_sec = run_tool(
        &docs_exec,
        "read_docs",
        json!({ "page": "monitor/website-monitor", "section": "Nonexistent" }),
    )
    .await;
    assert!(rd_bad_sec.success && rd_bad_sec.text.contains("has no section"));
    let rd_huge = run_tool(&docs_exec, "read_docs", json!({ "page": "huge/page" })).await;
    assert!(rd_huge.success && rd_huge.text.contains("\"isTruncated\":true"));

    let fdp_rec = run_tool(
        &docs_exec,
        "find_dashboard_page",
        json!({ "recordType": "Incident", "recordId": Uuid::new_v4().to_string() }),
    )
    .await;
    assert!(fdp_rec.success && fdp_rec.text.contains("/incidents/"));
    let fdp_q = run_tool(
        &docs_exec,
        "find_dashboard_page",
        json!({ "query": "monitors", "place": "monitoring" }),
    )
    .await;
    assert!(fdp_q.success && fdp_q.text.contains("pages"));

    // D. roll_back_change
    assert!(!run_tool(&exec, "roll_back_change", json!({})).await.success);
    assert!(
        !run_tool(&exec, "roll_back_change", json!({ "changeId": "missing" }))
            .await
            .success
    );
    assert!(
        !run_tool(&exec, "roll_back_change", json!({ "changeId": "bad-row" }))
            .await
            .success
    );
    assert!(
        !run_tool(&exec, "roll_back_change", json!({ "changeId": "non-k8s" }))
            .await
            .success
    );
    let r = run_tool(
        &exec,
        "roll_back_change",
        json!({ "changeId": "has-later" }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("later change")
    );
    let r = run_tool(
        &exec,
        "roll_back_change",
        json!({ "changeId": "bad-cluster-uuid" }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("does not name a cluster")
    );
    let r = run_tool(
        &exec,
        "roll_back_change",
        json!({ "changeId": "not-ready-cluster" }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("not ready")
    );
    let r = run_tool(
        &exec,
        "roll_back_change",
        json!({ "changeId": "missing-cluster" }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("is not connected")
    );
    let r = run_tool(
        &exec,
        "roll_back_change",
        json!({ "changeId": "protected-ns" }),
    )
    .await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("Nothing was rolled back")
    );
    let r = run_tool(
        &exec,
        "roll_back_change",
        json!({ "changeId": "ready-change", "reason": "High 5xx after deploy" }),
    )
    .await;
    assert!(
        r.success && r.text.contains("\"status\":\"planned\""),
        "ready rollback: {:?}",
        r.error_message
    );

    // E. open_code_pull_request & commit_code_to_branch
    let too_many: Vec<Value> = (0..11)
        .map(|i| json!({ "filePath": format!("f{i}.txt"), "content": "ok" }))
        .collect();
    assert!(
        !run_tool(
            &exec,
            "open_code_pull_request",
            json!({ "changes": [{ "filePath": "a.txt", "content": "ok" }] })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "open_code_pull_request",
            json!({ "title": "Fix", "changes": [] })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "open_code_pull_request",
            json!({ "title": "Fix", "changes": too_many })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "open_code_pull_request",
            json!({ "title": "Fix", "changes": ["bad"] })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "open_code_pull_request",
            json!({ "title": "Fix", "changes": [{ "filePath": "", "content": "x" }] })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "open_code_pull_request",
            json!({ "title": "Fix", "changes": [{ "filePath": "a.txt" }] })
        )
        .await
        .success
    );
    assert!(!run_tool(&exec, "open_code_pull_request", json!({ "title": "Fix", "changes": [{ "filePath": "big.txt", "content": "x".repeat(260 * 1024) }] })).await.success);
    assert!(!run_tool(&exec, "open_code_pull_request", json!({ "title": "Fix", "changes": [{ "filePath": "img.md", "content": "See [image omitted: PNG, 12 KB]" }] })).await.success);
    assert!(
        !run_tool(
            &exec,
            "open_code_pull_request",
            json!({ "title": "Fix", "changes": [{ "filePath": "../etc/passwd", "content": "x" }] })
        )
        .await
        .success
    );
    assert!(!run_tool(&exec, "open_code_pull_request", json!({ "title": "Fix", "changes": [{ "filePath": "a.txt", "content": "1" }, { "filePath": "a.txt", "content": "2" }] })).await.success);
    assert!(!run_tool(&exec, "open_code_pull_request", json!({ "repositoryId": Uuid::new_v4(), "title": "Fix", "changes": [{ "filePath": "a.txt", "content": "ok" }] })).await.success);
    let r = run_tool(&exec, "open_code_pull_request", json!({ "repositoryId": git_repo, "title": "Fix", "changes": [{ "filePath": "a.txt", "content": "ok" }] })).await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("Git server")
    );
    let no_code_writer_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(scripted_ch.clone()),
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(pg_service.clone(), owner_props(project_id, user_id));
    let r = run_tool(&no_code_writer_exec, "open_code_pull_request", json!({ "repositoryId": gh_repo, "title": "Fix", "changes": [{ "filePath": "a.txt", "content": "ok" }] })).await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("no code-host write backend")
    );
    let r = run_tool(&no_code_writer_exec, "commit_code_to_branch", json!({ "repositoryId": gh_repo, "branchName": "ai/fix-branch", "changes": [{ "filePath": "a.txt", "content": "ok" }] })).await;
    assert!(
        !r.success
            && r.error_message
                .as_deref()
                .unwrap_or("")
                .contains("no code-host write backend")
    );
    let r = run_tool(&exec, "open_code_pull_request", json!({ "repositoryId": gh_repo, "title": "Fix config", "description": "desc", "changes": [{ "filePath": "/src/app.rs", "content": "fn main() {}" }] })).await;
    assert!(
        r.success && r.text.contains("pull/42"),
        "open PR: {:?}",
        r.error_message
    );
    assert!(!run_tool(&exec, "commit_code_to_branch", json!({ "repositoryId": gh_repo, "changes": [{ "filePath": "a.txt", "content": "ok" }] })).await.success);
    assert!(!run_tool(&exec, "commit_code_to_branch", json!({ "repositoryId": gh_repo, "branchName": "-bad", "changes": [{ "filePath": "a.txt", "content": "ok" }] })).await.success);
    assert!(!run_tool(&exec, "commit_code_to_branch", json!({ "repositoryId": gh_repo, "branchName": "main", "changes": [{ "filePath": "a.txt", "content": "ok" }] })).await.success);
    let r = run_tool(&exec, "commit_code_to_branch", json!({ "repositoryId": gh_repo, "branchName": "ai/fix-branch", "changes": [{ "filePath": "a.txt", "content": "ok" }] })).await;
    assert!(
        r.success && r.text.contains("def456789012"),
        "commit: {:?}",
        r.error_message
    );

    // F. update_workflow
    assert!(!run_tool(&exec, "update_workflow", json!({})).await.success);
    assert!(
        !run_tool(
            &exec,
            "update_workflow",
            json!({ "workflowId": Uuid::new_v4(), "name": "Nope" })
        )
        .await
        .success
    );
    assert!(
        !run_tool(&exec, "update_workflow", json!({ "workflowId": wf_id }))
            .await
            .success
    );
    assert!(
        !run_tool(
            &exec,
            "update_workflow",
            json!({ "workflowId": wf_id, "steps": [] })
        )
        .await
        .success
    );
    let r = run_tool(&exec, "update_workflow", json!({
        "workflowId": wf_id,
        "name": "Updated Notify Flow",
        "description": "Sends alert updates",
        "steps": [
            { "id": "t1", "componentId": "manual", "nodeType": "Trigger", "arguments": {} },
            { "id": "a1", "componentId": "log", "nodeType": "Node", "arguments": { "value": "hi" } }
        ],
        "connections": [
            { "from": "t1", "fromPort": "execute", "to": "a1", "toPort": "in" }
        ]
    })).await;
    assert!(
        r.success && r.text.contains("Updated Notify Flow"),
        "update_workflow: {:?}",
        r.error_message
    );
    Ok(())
}

#[tokio::test]
async fn toolbox_backends_http_ch_and_agent_dispatch_live_pg_ch() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3", "RumSessionV1"]).await?
    );

    assert!(HttpClickHouseQueryClient::new("not a url", "u", "p", "db").is_err());
    assert!(HttpClickHouseQueryClient::from_url("not a url", "default").is_err());
    let server = ch_db.server();
    let ch_client = HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?
    .with_native_client(ch.clone());
    assert!(ch_client.native_client().is_some());
    let rows = ch_client
        .query_json_rows_with_settings("SELECT 1 AS ok", &[("max_rows_to_read", "100".to_string())])
        .await?;
    assert_eq!(rows.len(), 1);

    let from_url_client = HttpClickHouseQueryClient::from_url(
        &format!(
            "http://{}:{}@{}/{}",
            server.username,
            server.password,
            server.base_url.trim_start_matches("http://"),
            ch_db.database()
        ),
        "default",
    )?;
    assert_eq!(
        from_url_client
            .query_json_rows("SELECT 2 AS n")
            .await?
            .len(),
        1
    );

    // Mock HTTP server returning 400 then invalid JSONEachRow
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        for resp in [
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 10\r\nConnection: close\r\n\r\nbad syntax",
            "HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot-json\n",
        ] {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        }
    });
    let mock_ch =
        HttpClickHouseQueryClient::new(format!("http://{addr}"), "default", "", "oneuptime")?;
    let err_http = mock_ch.query_json_rows("SELECT 1").await;
    assert!(err_http.err().unwrap_or_default().contains("HTTP 400"));
    let err_json = mock_ch.query_json_rows("SELECT 1").await;
    assert!(err_json.err().unwrap_or_default().contains("JSONEachRow"));
    let _ = srv.await;

    let project_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let host_id = Uuid::new_v4();
    let ai_run_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi") VALUES ($1, 1, 'Agent Dispatch', 'agent-dispatch', FALSE)"#)
        .bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "isArchived", "complianceSummaryDueAt") VALUES ($1, 1, $2, 'k8s-a', 'k8s-a', 'k8s-a', 'Suggest', TRUE, FALSE, $3)"#)
        .bind(cluster_id).bind(project_id).bind(now).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "DockerHost" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "isArchived") VALUES ($1, 1, $2, 'dock-a', 'dock-a', 'dock-a', 'Suggest', TRUE, FALSE)"#)
        .bind(host_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount", "handedBackCount") VALUES ($1, 1, $2, 'Investigation', 'Running', 1, 0)"#)
        .bind(ai_run_id).bind(project_id).execute(&pool).await?;

    let kill_err = enqueue_kubectl_job(
        &pool,
        EnqueueKubectlJobRequest {
            project_id,
            cluster_id,
            command: "kubectl get pods".to_string(),
            origin: "AiInvestigation".to_string(),
            tier: "Read".to_string(),
            ai_run_id: Some(ai_run_id),
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: false,
        },
    )
    .await;
    assert!(kill_err.is_err());

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    for bad_cmd in [
        "",
        "kubectl get pods | grep a",
        "sudo kubectl get pods",
        "kubectl",
        "kubectl get secrets",
        "kubectl delete pod p",
        "kubectl rollout restart deploy/x",
        "kubectl auth reconcile",
    ] {
        let res = enqueue_kubectl_job(
            &pool,
            EnqueueKubectlJobRequest {
                project_id,
                cluster_id,
                command: bad_cmd.to_string(),
                origin: "AiInvestigation".to_string(),
                tier: "Read".to_string(),
                ai_run_id: Some(ai_run_id),
                suggestion_id: None,
                timeout_in_ms: None,
                allow_writes: false,
            },
        )
        .await;
        assert!(res.is_err(), "expected refusal for '{bad_cmd}'");
    }

    assert!(
        !test_resource_ai_access(&pool, project_id, "KubernetesCluster", cluster_id)
            .await?
            .reachable
    );
    assert!(
        !test_resource_ai_access(&pool, project_id, "DockerHost", host_id)
            .await?
            .reachable
    );

    assert!(enqueue_kubectl_job(
        &pool,
        EnqueueKubectlJobRequest {
            project_id,
            cluster_id,
            command: "get pods".to_string(),
            origin: "AiInvestigation".to_string(),
            tier: "Read".to_string(),
            ai_run_id: Some(ai_run_id),
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: false,
        }
    )
    .await
    .is_err());
    assert!(enqueue_resource_command_job(
        &pool,
        EnqueueResourceCommandJobRequest {
            project_id,
            resource_type: "DockerHost".to_string(),
            resource_id: host_id,
            command: "docker ps".to_string(),
            origin: "AiInvestigation".to_string(),
            tier: "Read".to_string(),
            ai_run_id: Some(ai_run_id),
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: false,
        }
    )
    .await
    .is_err());

    let k8s_agent_id = Uuid::new_v4();
    let res_agent_id = Uuid::new_v4();
    let stale = now - ChronoDuration::minutes(30);
    sqlx::query(r#"INSERT INTO "KubernetesAiAgent" ("_id", "version", "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", "agentVersion") VALUES ($1, 1, $2, $3, 'disconnected', $4, '1.2.3')"#)
        .bind(k8s_agent_id).bind(project_id).bind(cluster_id).bind(stale).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "ResourceAiAgent" ("_id", "version", "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", "agentVersion") VALUES ($1, 1, $2, 'DockerHost', $3, 'dock-a', 'disconnected', $4, '1.2.3')"#)
        .bind(res_agent_id).bind(project_id).bind(host_id).bind(stale).execute(&pool).await?;

    let k8s_off =
        test_resource_ai_access(&pool, project_id, "KubernetesCluster", cluster_id).await?;
    assert!(!k8s_off.reachable && k8s_off.message.contains("offline"));
    let dock_off = test_resource_ai_access(&pool, project_id, "DockerHost", host_id).await?;
    assert!(!dock_off.reachable && dock_off.message.contains("offline"));

    sqlx::query(r#"UPDATE "KubernetesAiAgent" SET "connectionStatus" = 'connected', "lastAliveAt" = $2 WHERE "_id" = $1"#)
        .bind(k8s_agent_id).bind(now).execute(&pool).await?;
    sqlx::query(r#"UPDATE "ResourceAiAgent" SET "connectionStatus" = 'connected', "lastAliveAt" = $2 WHERE "_id" = $1"#)
        .bind(res_agent_id).bind(now).execute(&pool).await?;

    assert!(
        test_resource_ai_access(&pool, project_id, "KubernetesCluster", cluster_id)
            .await?
            .reachable
    );
    assert!(
        test_resource_ai_access(&pool, project_id, "DockerHost", host_id)
            .await?
            .reachable
    );

    let k8s_job = enqueue_kubectl_job(
        &pool,
        EnqueueKubectlJobRequest {
            project_id,
            cluster_id,
            command: "kubectl rollout status deploy/web".to_string(),
            origin: "AiInvestigation".to_string(),
            tier: "Read".to_string(),
            ai_run_id: Some(ai_run_id),
            suggestion_id: None,
            timeout_in_ms: Some(15_000),
            allow_writes: false,
        },
    )
    .await;
    assert!(
        k8s_job.is_ok(),
        "kubectl enqueue failed: {:?}",
        k8s_job.err()
    );

    let res_job = enqueue_resource_command_job(
        &pool,
        EnqueueResourceCommandJobRequest {
            project_id,
            resource_type: "DockerHost".to_string(),
            resource_id: host_id,
            command: "docker ps".to_string(),
            origin: "AiInvestigation".to_string(),
            tier: "Read".to_string(),
            ai_run_id: Some(ai_run_id),
            suggestion_id: None,
            timeout_in_ms: Some(15_000),
            allow_writes: false,
        },
    )
    .await;
    assert!(
        res_job.is_ok(),
        "resource enqueue failed: {:?}",
        res_job.err()
    );

    assert!(enqueue_resource_command_job(
        &pool,
        EnqueueResourceCommandJobRequest {
            project_id,
            resource_type: "DockerHost".to_string(),
            resource_id: host_id,
            command: "docker restart web".to_string(),
            origin: "AiInvestigation".to_string(),
            tier: "SafeWrite".to_string(),
            ai_run_id: Some(ai_run_id),
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: false,
        }
    )
    .await
    .is_err());

    assert!(enqueue_resource_command_job(
        &pool,
        EnqueueResourceCommandJobRequest {
            project_id,
            resource_type: "DockerHost".to_string(),
            resource_id: host_id,
            command: "docker run --privileged alpine sh".to_string(),
            origin: "AiInvestigation".to_string(),
            tier: "RiskyWrite".to_string(),
            ai_run_id: Some(ai_run_id),
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: true,
        }
    )
    .await
    .is_err());

    for i in 0..24 {
        let jid = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "RunnerJob" ("_id", "createdAt", "updatedAt", "version", "projectId", "stepId", "runsOnGlobalRunner", "status", "stepType", "origin", "aiRunId", "script", "timeoutInMs", "claimDeadlineAt") VALUES ($1, $2, $2, 1, $3, $4, FALSE, 'Completed', 'Kubectl', 'AiInvestigation', $5, 'kubectl get pods', 60000, $2)"#)
            .bind(jid).bind(now).bind(project_id).bind(format!("q-{i}")).bind(ai_run_id).execute(&pool).await?;
    }
    let quota_err = enqueue_kubectl_job(
        &pool,
        EnqueueKubectlJobRequest {
            project_id,
            cluster_id,
            command: "kubectl get pods".to_string(),
            origin: "AiInvestigation".to_string(),
            tier: "Read".to_string(),
            ai_run_id: Some(ai_run_id),
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: false,
        },
    )
    .await;
    assert!(quota_err
        .err()
        .unwrap_or_default()
        .contains("quota exceeded"));
    Ok(())
}

#[tokio::test]
async fn toolbox_clickhouse_profiles_security_events_and_baseline_anomaly_live() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3", "RumSessionV1"]).await?
    );
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CH Analytics', 'ch-analytics')"#)
        .bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceColor") VALUES ($1, 1, $2, 'payments', 'payments', '#3b82f6')"#)
        .bind(svc_id).bind(project_id).execute(&pool).await?;

    let scripted: Arc<dyn ClickHouseQueryClient> = Arc::new(ScriptedChClient {
        handler: Arc::new(|sql: &str| {
            if sql.contains("FROM ProfileSampleItemV3") {
                if sql.contains("profileType = 'empty_type'") {
                    return Ok(vec![]);
                }
                return Ok(vec![
                    json!({
                        "sampleValue": "400",
                        "stacktrace": [
                            "hash_password@src/auth/hash.rs:42",
                            "login_handler@src/api/login.rs:18",
                            "std::rt::lang_start"
                        ],
                        "frameTypes": ["rust", "rust", "rust"]
                    }),
                    json!({
                        "sampleValue": 100,
                        "stacktrace": ["libc_memcpy@libc.so", "login_handler@src/api/login.rs:25"],
                        "frameTypes": ["native", "rust"]
                    }),
                    json!({ "sampleValue": 0, "stacktrace": ["ignored"] }),
                ]);
            }
            if sql.contains("FROM ProfileItemV3") {
                return Ok(vec![
                    json!({ "profileType": "cpu", "serviceId": "svc-1", "profileCount": 3 }),
                ]);
            }
            if sql.contains("FROM SecurityEventItemV1") {
                if sql.contains("GROUP BY className") {
                    return Ok(vec![
                        json!({ "className": "Authentication", "severityName": "High", "count": 4 }),
                    ]);
                }
                return Ok(vec![
                    json!({
                        "time": "2026-12-21 12:00:00.000",
                        "className": "Detection Finding",
                        "severityId": 5,
                        "severityName": "Critical",
                        "ruleName": "SSH Brute Force",
                        "principalUser": "alice",
                        "principalHost": "web-01",
                        "principalIp": "203.0.113.10",
                        "targetUser": "root",
                        "observables": ["203.0.113.10", "alice"]
                    }),
                    json!({
                        "time": "2026-12-21T12:05:00Z",
                        "className": "Authentication",
                        "severityId": "3",
                        "severityName": "Medium",
                        "principalUser": "alice",
                        "targetHost": "db-01",
                        "targetIp": "10.0.0.5"
                    }),
                ]);
            }
            if sql.contains("FROM MetricBaselineHourly") {
                if sql.contains("name = 'fallback_metric'") {
                    return Err("UNKNOWN_TABLE: MetricBaselineHourly doesn't exist".to_string());
                }
                if sql.contains("name = 'insufficient_metric'") {
                    return Ok(vec![
                        json!({ "sampleCount": 1, "meanVal": 10.0, "stddevVal": 1.0 }),
                    ]);
                }
                if sql.contains("name = 'zero_var_metric'") {
                    return Ok(vec![
                        json!({ "sampleCount": 10, "meanVal": 10.0, "stddevVal": 0.0 }),
                    ]);
                }
                return Ok(vec![json!({
                    "sampleCount": 20,
                    "meanVal": 50.0,
                    "stddevVal": 5.0,
                    "medianVal": 49.0,
                    "p95Val": 58.0
                })]);
            }
            if sql.contains("FROM MetricItemV3") {
                if sql.contains("stddevPop(value)") {
                    if sql.contains("name = 'insufficient_metric'") {
                        return Ok(vec![json!({ "sampleCount": 0 })]);
                    }
                    return Ok(vec![
                        json!({ "sampleCount": 12, "meanVal": 50.0, "stddevVal": 5.0, "medianVal": 50.0, "p95Val": 57.0 }),
                    ]);
                }
                if sql.contains("name = 'no_recent_metric'") {
                    return Ok(vec![]);
                }
                if sql.contains("name = 'low_anom_metric'") {
                    return Ok(vec![
                        json!({ "name": "low_anom_metric", "recentAvg": 5.0, "recentMax": 6.0, "samples": 4 }),
                    ]);
                }
                if sql.contains("name = 'normal_metric'") {
                    return Ok(vec![
                        json!({ "name": "normal_metric", "recentAvg": 52.0, "recentMax": 55.0, "samples": 4 }),
                    ]);
                }
                return Ok(vec![
                    json!({ "name": "high_anom_metric", "recentAvg": 95.0, "recentMax": 99.0, "samples": 4 }),
                ]);
            }
            Ok(vec![])
        }),
    });

    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(scripted.clone()),
        ToolCallerContext {
            project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    );

    // 1. Profiles
    for pt in [
        "cpu",
        "wall",
        "memory",
        "allocations",
        "locks",
        "goroutines",
        "empty_type",
    ] {
        let r = run_tool(&exec, "get_profile_hotspots", json!({ "profileType": pt, "serviceId": svc_id.to_string(), "onlyOwnCode": pt == "cpu" })).await;
        assert!(r.success, "hotspots({pt}) failed: {:?}", r.error_message);
    }
    let cmp = run_tool(
        &exec,
        "compare_profiles",
        json!({ "changeTime": "2026-12-21T12:00:00Z", "windowMinutes": 30, "profileType": "cpu" }),
    )
    .await;
    assert!(cmp.success && cmp.text.contains("beforeWindow"));
    assert!(
        !run_tool(&exec, "compare_profiles", json!({ "changeTime": "bad" }))
            .await
            .success
    );
    assert!(!run_tool(&exec, "compare_profiles", json!({ "afterStartTime": "2026-12-21T12:00:00Z", "afterEndTime": "2026-12-21T11:00:00Z" })).await.success);
    assert!(
        !run_tool(
            &exec,
            "compare_profiles",
            json!({
                "afterStartTime": "2026-12-21T11:00:00Z", "afterEndTime": "2026-12-21T12:00:00Z",
                "beforeStartTime": "2026-12-21T11:00:00Z", "beforeEndTime": "2026-12-21T10:00:00Z"
            })
        )
        .await
        .success
    );

    assert!(
        !run_tool(&exec, "get_profile_function", json!({}))
            .await
            .success
    );
    let pf_hit = run_tool(
        &exec,
        "get_profile_function",
        json!({
            "functionName": "login_handler",
            "beforeStartTime": "2026-12-21T10:00:00Z",
            "beforeEndTime": "2026-12-21T11:00:00Z"
        }),
    )
    .await;
    assert!(
        pf_hit.success
            && pf_hit.text.contains("\"found\":true")
            && pf_hit.text.contains("beforeComparison")
    );
    let pf_miss = run_tool(
        &exec,
        "get_profile_function",
        json!({ "functionName": "missing_fn" }),
    )
    .await;
    assert!(pf_miss.success && pf_miss.text.contains("\"found\":false"));

    // 2. Security events
    let se = run_tool(
        &exec,
        "search_security_events",
        json!({
            "severityNames": ["Critical", "High"],
            "classNames": ["Detection Finding"],
            "messageSearchText": "ssh",
            "principalUser": "alice",
            "principalHost": "web-01",
            "principalIp": "203.0.113.10",
            "observable": "alice",
            "processName": "sshd",
            "commandLineSearchText": "auth"
        }),
    )
    .await;
    assert!(se.success && se.text.contains("SSH Brute Force"));
    let ses = run_tool(
        &exec,
        "security_event_summary",
        json!({ "observable": "alice", "severity": "High", "className": "Authentication" }),
    )
    .await;
    assert!(ses.success && ses.text.contains("Authentication"));
    assert!(
        !run_tool(&exec, "security_entity_activity", json!({}))
            .await
            .success
    );
    let sea = run_tool(
        &exec,
        "security_entity_activity",
        json!({ "values": ["alice", "203.0.113.10", "never_seen"], "hours": 48 }),
    )
    .await;
    assert!(
        sea.success && sea.text.contains("Critical") && sea.text.contains("not seen in window")
    );

    // 3. baseline_anomaly
    assert!(!run_tool(&exec, "baseline_anomaly", json!({})).await.success);
    assert!(
        !run_tool(
            &exec,
            "baseline_anomaly",
            json!({ "metricName": "m", "sensitivity": "Extreme" })
        )
        .await
        .success
    );
    assert!(
        !run_tool(
            &exec,
            "baseline_anomaly",
            json!({ "metricName": "m", "atTime": "not-iso" })
        )
        .await
        .success
    );

    let mut scoped_map = BTreeMap::new();
    scoped_map.insert("MetricItemV3".to_string(), TelemetryScope::nothing());
    let scoped_exec = exec.clone().with_telemetry_scopes(scoped_map);
    let scope_err = run_tool(
        &scoped_exec,
        "baseline_anomaly",
        json!({ "metricName": "high_anom_metric" }),
    )
    .await;
    assert!(
        !scope_err.success
            && scope_err
                .error_message
                .as_deref()
                .unwrap_or("")
                .contains("scoped to specific services")
    );

    for (metric, sens, expected_substr) in [
        ("high_anom_metric", "High", "above expected range"),
        ("low_anom_metric", "Low", "below expected range"),
        ("normal_metric", "Medium", "within expected range"),
        ("no_recent_metric", "Medium", "stopped reporting"),
        ("zero_var_metric", "Medium", "zero variance"),
        (
            "insufficient_metric",
            "Medium",
            "insufficient baseline data",
        ),
        ("fallback_metric", "Medium", "MetricItemV3"),
    ] {
        let r = run_tool(&exec, "baseline_anomaly", json!({ "metricName": metric, "sensitivity": sens, "entityId": svc_id, "atTime": "2026-12-21T12:00:00Z" })).await;
        assert!(
            r.success && r.text.contains(expected_substr),
            "baseline({metric}): ok={} text={} err={:?}",
            r.success,
            r.text,
            r.error_message
        );
    }

    // 4. clickhouse_tools
    for agg in ["Avg", "Max", "Min", "Sum", "Count", "P95", "P99"] {
        assert!(run_tool(&exec, "query_metrics", json!({ "metricName": "normal_metric", "serviceId": svc_id, "aggregationType": agg })).await.success);
    }
    assert!(run_tool(&exec, "search_logs", json!({ "bodySearchText": "err", "traceId": "abc", "serviceId": svc_id, "severityTexts": ["ERROR"] })).await.success);
    assert!(
        run_tool(
            &exec,
            "log_histogram",
            json!({ "bodySearchText": "err", "serviceId": svc_id })
        )
        .await
        .success
    );
    assert!(
        run_tool(
            &exec,
            "query_traces",
            json!({ "serviceId": svc_id, "nameSearchText": "GET", "hasException": true })
        )
        .await
        .success
    );
    assert!(!run_tool(&exec, "get_trace", json!({})).await.success);
    assert!(
        run_tool(&exec, "get_trace", json!({ "traceId": "trace-1" }))
            .await
            .success
    );
    assert!(
        !run_tool(&exec, "get_change_details", json!({}))
            .await
            .success
    );
    assert!(
        run_tool(&exec, "get_change_details", json!({ "changeId": "chg-1" }))
            .await
            .success
    );
    assert!(
        run_tool(&exec, "lookup_threat_intel", json!({ "values": [] }))
            .await
            .success
    );
    assert!(
        run_tool(
            &exec,
            "lookup_threat_intel",
            json!({ "values": ["203.0.113.10"] })
        )
        .await
        .success
    );
    assert!(
        run_tool(&exec, "query_rum_web_vitals", json!({}))
            .await
            .success
    );
    assert!(run_tool(&exec, "query_containers", json!({})).await.success);
    assert!(
        !run_tool(&exec, "query_network_transceivers", json!({}))
            .await
            .success
    );

    // query_feature_flag_impact with real native ClickHouse client
    let server = ch_db.server();
    let real_ch: Arc<dyn ClickHouseQueryClient> = Arc::new(
        HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            ch_db.database(),
        )?
        .with_native_client(ch.clone()),
    );
    let ff_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(real_ch),
        ToolCallerContext {
            project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    );
    let ff_res = run_tool(
        &ff_exec,
        "query_feature_flag_impact",
        json!({ "flagKey": "checkout_v2", "onlyRegressions": true, "limit": 5 }),
    )
    .await;
    assert!(
        ff_res.success,
        "query_feature_flag_impact failed: {:?}",
        ff_res.error_message
    );
    Ok(())
}

/// Regression for #16408: `fix_data_security_issue_with_ai` emits valid Runner-claimable
/// `CodeFixTaskType` values (`CodeRequest` / `FixSensitiveDataInTelemetry` — never the
/// unclaimable `"DataSecurityIssue"`), populates `taskContext`, respects `enableAi`, and
/// produces runs claimable by `PgAiPipelinesStore::claim_next_code_fix_run`.
#[tokio::test]
async fn fix_data_security_issue_with_ai_emits_claimable_task_types_and_context() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "useGlobalRunners")
           VALUES (1, 'DS Fix 16408', $1, TRUE) RETURNING "_id""#,
    )
    .bind(format!("ds-fix-16408-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let user_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug, "isEmailVerified")
           VALUES (1, $1, $2, TRUE) RETURNING "_id""#,
    )
    .bind(format!("ds-fix-{}@example.com", Uuid::new_v4().simple()))
    .bind(format!("ds-fix-user-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let repo_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug, "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId")
           VALUES (1, $1, 'app', 'app', 'GitHub', 'acme', 'app', 'main', 'inst-1') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    let svc_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug)
           VALUES (1, $1, 'checkout-api', 'checkout-api') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    let cloud_store: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DataStore" (version, "projectId", name, kind, "storeKey", environment, exposure, sensitivity, "findingCount", "openIssueCount", "riskScore", "isAiData", "isArchived", "isContentScanEnabled", "isPublicByDesign", "isTableHealthEnabled")
           VALUES (1, $1, 'prod-s3', 'Amazon S3', 'aws:s3:prod-s3', 'Production', 'Public', 'Restricted', 0, 1, 90, FALSE, FALSE, TRUE, FALSE, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    let logs_store: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DataStore" (version, "projectId", name, kind, "storeKey", "serviceId", environment, exposure, sensitivity, "findingCount", "openIssueCount", "riskScore", "isAiData", "isArchived", "isContentScanEnabled", "isPublicByDesign", "isTableHealthEnabled")
           VALUES (1, $1, 'checkout logs', 'Logs', $2, $3, 'Production', 'Internal', 'Confidential', 1, 1, 80, FALSE, FALSE, TRUE, FALSE, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("telemetry:logs:{svc_id}"))
    .bind(svc_id)
    .fetch_one(&pool)
    .await?;

    let infra_issue: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DataSecurityIssue" (version, "projectId", "dataStoreId", "issueKey", "checkId", title, evidence, severity, status)
           VALUES (1, $1, $2, 'k-infra', 'public-bucket', 'S3 bucket is public', 'ACL grants AllUsers', 'High', 'Open') RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(cloud_store)
    .fetch_one(&pool)
    .await?;

    let telemetry_issue: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DataSecurityIssue" (version, "projectId", "dataStoreId", "issueKey", "checkId", title, evidence, severity, status)
           VALUES (1, $1, $2, 'k-tel', 'sensitive-data-in-telemetry', 'SSN logged in checkout-api', 'log.body matched ssn', 'Critical', 'Open') RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(logs_store)
    .fetch_one(&pool)
    .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let code_tasks = seed_ready_code_tasks(&pool, &pg_service, project_id).await?;
    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(pg_service, owner_props(project_id, user_id))
    .with_code_tasks(code_tasks);

    let pipelines = PgAiPipelinesStore::new(pool.clone());
    let runner_task_types: Vec<String> =
        ou_code_host::task_type::CodeFixTaskType::runner_task_types()
            .into_iter()
            .map(|t| t.as_str().to_string())
            .collect();
    let claimer = CodeFixClaimer {
        kind: CodeWorkerKind::GlobalRunner,
        worker_id: Some(Uuid::new_v4().to_string()),
        project_id: Some(project_id.to_string()),
        claimable_task_types: runner_task_types,
        keeps_connection_repositories_off: false,
        pushes_with_run_tokens: false,
    };

    // 1. Standard Data Security issue -> CodeRequest with request.message, claimable by Runner.
    let res1 = run_tool(
        &exec,
        "fix_data_security_issue_with_ai",
        json!({ "dataSecurityIssueId": infra_issue, "codeRepositoryId": repo_id }),
    )
    .await;
    assert!(res1.success, "infra fix failed: {:?}", res1.error_message);
    let out1: Value = serde_json::from_str(&res1.text)?;
    let run1_id = out1["runId"].as_str().ok_or("missing runId")?;
    assert_eq!(out1["codeFixTaskType"], json!("CodeRequest"));

    let (tt1, ctx1): (String, Value) = sqlx::query_as(
        r#"SELECT "codeFixTaskType", "taskContext" FROM "AIRun" WHERE "_id" = $1::uuid"#,
    )
    .bind(run1_id)
    .fetch_one(&pool)
    .await?;
    assert!(ou_code_host::task_type::CodeFixTaskType::is_valid_task_type(&tt1));
    assert_eq!(
        ou_code_host::task_type::CodeFixTaskType::from_database_value(Some(&tt1)),
        ou_code_host::task_type::CodeFixTaskType::CodeRequest
    );
    assert!(
        ctx1["request"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("S3 bucket is public"),
        "expected request.message in taskContext: {ctx1}"
    );
    let claimed1 = pipelines
        .claim_next_code_fix_run(&claimer)
        .await?
        .ok_or("Runner must be able to claim CodeRequest run")?;
    assert_eq!(claimed1.id, run1_id);

    // 2. Telemetry leak issue -> FixSensitiveDataInTelemetry with telemetryLeakFix context, claimable by Runner.
    let res2 = run_tool(
        &exec,
        "fix_data_security_issue_with_ai",
        json!({ "dataSecurityIssueId": telemetry_issue, "codeRepositoryId": repo_id }),
    )
    .await;
    assert!(
        res2.success,
        "telemetry fix failed: {:?}",
        res2.error_message
    );
    let out2: Value = serde_json::from_str(&res2.text)?;
    let run2_id = out2["runId"].as_str().ok_or("missing runId")?;
    assert_eq!(
        out2["codeFixTaskType"],
        json!("FixSensitiveDataInTelemetry")
    );

    let (tt2, ctx2): (String, Value) = sqlx::query_as(
        r#"SELECT "codeFixTaskType", "taskContext" FROM "AIRun" WHERE "_id" = $1::uuid"#,
    )
    .bind(run2_id)
    .fetch_one(&pool)
    .await?;
    assert!(ou_code_host::task_type::CodeFixTaskType::is_valid_task_type(&tt2));
    assert_eq!(
        ou_code_host::task_type::CodeFixTaskType::from_database_value(Some(&tt2)),
        ou_code_host::task_type::CodeFixTaskType::FixSensitiveDataInTelemetry
    );
    assert_eq!(
        ctx2["telemetryLeakFix"]["serviceId"],
        json!(svc_id.to_string())
    );
    assert_eq!(ctx2["telemetryLeakFix"]["ownerKind"], json!("Service"));
    let claimed2 = pipelines
        .claim_next_code_fix_run(&claimer)
        .await?
        .ok_or("Runner must be able to claim FixSensitiveDataInTelemetry run")?;
    assert_eq!(claimed2.id, run2_id);

    // 3. Disabled AI on project -> refuses cleanly without queueing a run.
    let disabled_issue: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DataSecurityIssue" (version, "projectId", "dataStoreId", "issueKey", "checkId", title, severity, status)
           VALUES (1, $1, $2, 'k-disabled', 'public-bucket', 'Disabled AI check', 'Medium', 'Open') RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(cloud_store)
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let res3 = run_tool(
        &exec,
        "fix_data_security_issue_with_ai",
        json!({ "dataSecurityIssueId": disabled_issue, "codeRepositoryId": repo_id }),
    )
    .await;
    assert!(
        !res3.success,
        "disabled AI project must refuse fix_data_security_issue_with_ai"
    );

    Ok(())
}
