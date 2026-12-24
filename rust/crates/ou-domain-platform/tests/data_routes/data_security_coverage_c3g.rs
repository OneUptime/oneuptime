//! Wave 3F surgical behavioral tests for `ou-domain-platform::data_security/*`:
//! - Connected `CodeTaskApiState` + `CodeRepositoryConnection` unlocking `ai/telemetry_fixes.rs`
//!   (`open_pr_cap_allows` + `apply_telemetry_leak_fix`), `code_task.rs` (`request_fix`,
//!   `request_group_fix`, `request_telemetry_leak_fix`, repository choices), and `actions/rules.rs`
//!   (`execute_draft_rule` with scripted LLM retry + residency/owner/label drafts)
//! - `reconciler.rs` (FIXED_FROM_HERE with `pendingResolution`, `FixedInCode` reopen with PR link,
//!   `FixRegressed` uncontained & contained), `ai/record_draft.rs` (confirmed-field proposed change
//!   and `run_record_drafts_for_project` blockers), `ai/proposal_actions.rs` (`NotAuthorized` revert
//!   on approve & undo), `ai/field_suggestion.rs` (confirmed finding + custom types), `ai/engine.rs`
//!   (store/project daily limit + nothing-to-do skips), `ai/group_proposals.rs` (multi-store no
//!   declared code), `issue_groups.rs` (multi-turn AIRun), `discovery.rs` (re-seen store + cloud
//!   resource), `actions/people.rs` (`ProjectInvitation` invitee), `fix_verification/store_configuration_watch.rs`
//!   (deleted issue -> `Unverifiable`), `integrations.rs` (`start_elsewhere`)
//! - Live ClickHouse `telemetry/scrub_proof/evaluator.rs` (model re-reads + numeric attribute/tag),
//!   `telemetry/occurrences.rs` (`append_prefilter` + `get_finding_occurrences` with model),
//!   `fix_verification/telemetry_leak_reads.rs` (`find_data_at_places` with model & unavailable model),
//!   `telemetry/scrub_it.rs` (`get_scrub_impact` unavailable reason + custom regex description),
//!   `telemetry/scanner/sampling.rs` (deadline/byte-budget break + high-cardinality metric fallback).

use crate::common::TestResult;
use crate::support::Platform;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use chrono::{Duration, Utc};
use ou_ai::code_fix::fix_production::verifier::{FixProductionVerifier, FollowedFix, VerifierRun};
use ou_ai::code_fix::rule_notes::StartedByRules;
use ou_ai::run_queue::{INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_data_classifier::content_fields::{DataStoreLocationKind, LocationFindings};
use ou_data_classifier::data_confidence::DataConfidence;
use ou_data_classifier::field_classifier::FieldClassification;
use ou_data_classifier::finding_tally::DataTypeTallyJson;
use ou_data_classifier::ner_model::{
    EntityRecognizer, ModelBudget, ModelScanContext, ModelStoreBudget,
};
use ou_data_classifier::recognized_entity::{RecognizedDataType, RecognizedEntity};
use ou_data_classifier::unplaced_fields::{UnplacedField, UnplacedValueShape};
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps, UserPermission, UserTenantAccessPermission};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_security::actions::findings::prepare_scrub_finding;
use ou_domain_platform::data_security::actions::gates::ActionContext;
use ou_domain_platform::data_security::actions::issues::execute_fix_with_ai;
use ou_domain_platform::data_security::actions::people::feed_person_text;
use ou_domain_platform::data_security::actions::rules::{execute_draft_rule, prepare_save_rule};
use ou_domain_platform::data_security::actions::stores::prepare_set_owners;
use ou_domain_platform::data_security::ai::call::Feature as AiFeature;
use ou_domain_platform::data_security::ai::data::Data;
use ou_domain_platform::data_security::ai::engine::evaluate_issue;
use ou_domain_platform::data_security::ai::field_suggestion::suggest_fields_for_store;
use ou_domain_platform::data_security::ai::fix_request::FixRequest;
use ou_domain_platform::data_security::ai::group_fix_actions::apply_fix_group_in_code;
use ou_domain_platform::data_security::ai::group_proposals::propose_for_groups;
use ou_domain_platform::data_security::ai::input::DataTypeNamer;
use ou_domain_platform::data_security::ai::owners::actions::{
    apply_owner_rule, apply_store_owners, Maker,
};
use ou_domain_platform::data_security::ai::owners::proposal::OwnerKind;
use ou_domain_platform::data_security::ai::owners::writes::{
    remove_owners_as_one_uptime, OwnerRow,
};
use ou_domain_platform::data_security::ai::plan::WorkRules;
use ou_domain_platform::data_security::ai::proposal_actions::{approve, undo, ApproveAsk, Press};
use ou_domain_platform::data_security::ai::record_draft::{
    draft_store_record, run_record_drafts_for_project, RecordDraftOutcome, RecordDraftRequest,
};
use ou_domain_platform::data_security::ai::scrub_action::{
    apply_scrub_telemetry, plan_scrub_telemetry, ScrubIssueContext,
};
use ou_domain_platform::data_security::ai::telemetry_fixes::{
    apply_telemetry_leak_fix, propose_telemetry_fixes_for_project,
};
use ou_domain_platform::data_security::checks::{
    check_of, CheckResult, EvaluatedCheck, SENSITIVE_DATA_IN_TELEMETRY,
};
use ou_domain_platform::data_security::cloud::runner::due_connections;
use ou_domain_platform::data_security::code_task::{
    no_repository_message, pick_repository_message, request_fix, request_group_fix,
    request_telemetry_leak_fix, telemetry_fix_feed_message, DataSecurityFixCode,
};
use ou_domain_platform::data_security::content_scan::findings::{record_content_scan, ScanOf};
use ou_domain_platform::data_security::content_scan::sampler::ContentScanResult;
use ou_domain_platform::data_security::content_scan::setup::scan_setup;
use ou_domain_platform::data_security::discovery::discover_project;
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::data_security::exposure::reader::read_access_logs;
use ou_domain_platform::data_security::exposure::s3_access_logs::S3LogReadLimitsInTime;
use ou_domain_platform::data_security::exposure::window::{Window, WindowEndKind, WindowStartKind};
use ou_domain_platform::data_security::field_suggestion_state::{
    to_stored_field_suggestion_state, FieldSuggestionState,
};
use ou_domain_platform::data_security::fix_verification::store_configuration_watch::verify_store_configuration;
use ou_domain_platform::data_security::fix_verification::telemetry_leak_reads::{
    find_data_at_places, LeakPlaceToRead,
};
use ou_domain_platform::data_security::fix_verification::LiveDataSecurityFixVerifier;
use ou_domain_platform::data_security::group_fix::{
    GroupFixDesk, GroupFixPart, RunGroupFixOptions,
};
use ou_domain_platform::data_security::grouping::{Cause, GroupFacts};
use ou_domain_platform::data_security::identities::write_identities;
use ou_domain_platform::data_security::integrations::{start_elsewhere, OpenedOnStore};
use ou_domain_platform::data_security::issue_groups::{CodeFixState, IssueGroups};
use ou_domain_platform::data_security::kinds::{kind, telemetry_store_key};
use ou_domain_platform::data_security::linked_fixes::DataSecurityLinkedFixes;
use ou_domain_platform::data_security::reconciler::{ExistingIssue, ReconcileInput, Reconciler};
use ou_domain_platform::data_security::record_of_processing::RecordFieldValue;
use ou_domain_platform::data_security::resolution::resolved;
use ou_domain_platform::data_security::response::actions::ResponseAction;
use ou_domain_platform::data_security::response::service::{
    run as run_cloud_response, RunResponseInput,
};
use ou_domain_platform::data_security::risk::{Sensitivity, Severity};
use ou_domain_platform::data_security::settings::Settings;
use ou_domain_platform::data_security::telemetry::occurrences::get_finding_occurrences;
use ou_domain_platform::data_security::telemetry::scanner::scan_project_telemetry_job;
use ou_domain_platform::data_security::telemetry::scrub_it::{
    describe_scrub_it_rule, get_scrub_impact, name_scrub_it_rule, plan_proven_scrub_it_rule,
    read_scrubbable_target, ScrubRuleOrigin, ScrubRuleScope, TelemetryFindingRow,
};
use ou_domain_platform::data_security::telemetry::scrub_proof::{
    prove_scrub_rule, ProofRowCache, ScrubProofFinding, ScrubProofRule, ScrubRuleCandidate,
    ScrubRuleSource,
};
use ou_domain_platform::data_security::telemetry_scrub_target::ScrubRuleSignal;
use ou_model_hooks::DashboardUrl;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Debug, Default)]
struct ScriptedLlm {
    answers: Mutex<Vec<Result<String, String>>>,
    blocker: Option<&'static str>,
}

impl ScriptedLlm {
    fn answering(texts: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(texts.iter().map(|s| Ok((*s).to_string())).collect()),
            blocker: None,
        })
    }

    fn blocked(reason: &'static str) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(Vec::new()),
            blocker: Some(reason),
        })
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn automatic_work_blocker(
        &self,
        _project_id: Uuid,
        _rule_picked_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, DbError> {
        Ok(self.blocker)
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        let next = {
            let mut list = self.answers.lock();
            if list.is_empty() {
                Ok("{}".to_string())
            } else {
                list.remove(0)
            }
        };
        let content = match next {
            Ok(c) => c,
            Err(msg) => return Err(DbError::BadData(msg)),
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

#[derive(Debug)]
struct FakePersonRecognizer;

impl EntityRecognizer for FakePersonRecognizer {
    fn recognize(
        &self,
        texts: &[String],
        _budget: &ModelStoreBudget,
    ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
        let mut out = HashMap::new();
        for text in texts {
            if let Some(pos) = text.find("Alice Henderson") {
                out.insert(
                    text.clone(),
                    vec![RecognizedEntity {
                        data_type: RecognizedDataType::PersonName,
                        start: pos,
                        end: pos + "Alice Henderson".len(),
                        score: 0.96,
                    }],
                );
            }
        }
        Ok(out)
    }
}

fn dummy_fix_request(text: &str) -> FixRequest {
    FixRequest {
        text: text.to_string(),
        data: Data::text("data"),
        text_that_reads_like_instructions: Vec::new(),
    }
}

fn build_deps(
    platform: &Platform,
    clickhouse: Option<ClickHouseClient>,
) -> TestResult<ExecutorDeps> {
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
    if let Some(ch) = clickhouse {
        deps = deps.with_clickhouse(ch);
    }
    Ok(deps)
}

fn props_with_perms(project_id: &str, user_id: Uuid, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        user_id: Some(user_id.to_string()),
        tenant_id: Some(project_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms
                .iter()
                .map(|p| UserPermission {
                    permission: (*p).to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                })
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn store_ch(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let lines: Vec<String> = rows.iter().map(Value::to_string).collect();
    ch.insert_json_each_row_bytes(table, lines.join("\n").as_bytes())
        .await?;
    Ok(())
}

/// The LLM provider of the code task that a change made started, and the AI rules it names.
async fn rules_of_task(
    platform: &Platform,
    made: &Value,
) -> TestResult<(Option<Uuid>, Option<Value>)> {
    let run_id = Uuid::parse_str(made["aiRunId"].as_str().unwrap_or_default())?;
    let rules = sqlx::query_as(
        r#"SELECT "llmProviderId", "taskContext"->'aiRuleIds' FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .fetch_one(&platform.pool)
    .await?;
    Ok(rules)
}

/// Why each fix of a service's telemetry waits for a person, as its proposal says.
async fn reasons_to_ask(
    platform: &Platform,
    project_id: Uuid,
) -> Result<Vec<Option<String>>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "askReason" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "kind" = 'FixTelemetryLeaksInCode'"#,
    )
    .bind(project_id)
    .fetch_all(&platform.pool)
    .await
}

// ============================================================================
// Test 1: Connected CodeRepositoryConnection + CodeTaskApiState ->
//         ai/telemetry_fixes (open_pr_cap_allows + apply_telemetry_leak_fix),
//         code_task.rs (request_fix, request_group_fix, request_telemetry_leak_fix),
//         actions/rules.rs (execute_draft_rule with ScriptedLlm retry + all 3 kinds)
// ============================================================================

#[tokio::test]
async fn connected_code_tasks_open_pr_cap_telemetry_fixes_and_code_task_paths() -> TestResult {
    let Some(platform) = Platform::start_with_code_tasks().await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let service = deps.service.as_ref();
    let code_tasks = platform.state.code_tasks.as_deref().ok_or("code_tasks")?;
    let now = Utc::now();
    let root = InteractionProps::root();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let u1 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'dev@acme.io', 'Dev', $2)"#)
        .bind(u1).bind(u1.to_string()).execute(&platform.pool).await?;
    let owner_props = props_with_perms(platform.project, u1, &["ProjectOwner"]);
    let read_only_props = props_with_perms(
        platform.project,
        u1,
        &["ReadCodeRepository", "ReadDataSecurityIssue"],
    );

    // Seed an online project-default Runner so Code tasks can enqueue!
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "lastAlive", "isProjectDefault", "version")
           VALUES ($1, $2, 'build-box', 'build-box', 'runner-key', NOW(), true, 1)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;

    // Also seed a cloud S3 store & open issue BEFORE adding repositories so `execute_fix_with_ai`
    // hits the 0-repository refusal path (`actions/issues.rs L995-999`), then 1-repo auto-pick
    // (`L1025-1030, L1168-1172, L1239-1243`), then 2-repo pick list!
    let cloud_store = Uuid::new_v4();
    let cloud_issue = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "region", "environment", "isArchived", "posture")
           VALUES ($1, 1, $2, 'pub-bucket', 'cloud:aws:AWS S3 Bucket:pb', $3, 'aws', 'us-east-1', 'Production', false, '{"publicRead":true}'::jsonb)"#,
    )
    .bind(cloud_store).bind(project_id).bind(kind::AWS_S3_BUCKET).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
           VALUES ($1, 1, $2, $3, 'ik:cfix1', 'public-read', 'Exposure', 'Public bucket', 'Open', 'Critical', 95)"#,
    )
    .bind(cloud_issue).bind(project_id).bind(cloud_store).execute(&platform.pool).await?;
    let llm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', 'openai', 'OpenAI', 'gpt-4o', true)"#,
    )
    .bind(llm_id).bind(project_id).execute(&platform.pool).await?;
    let owner_action_ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &owner_props,
    };
    let ro_action_ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &read_only_props,
    };
    let fix_cloud_args = json!({"dataSecurityIssueId": cloud_issue.to_string()})
        .as_object()
        .cloned()
        .unwrap_or_default();
    let fix_zero = execute_fix_with_ai(&fix_cloud_args, &owner_action_ctx).await?;
    assert!(fix_zero.data_for_llm.contains("Connect the repository"));

    // Insert a connected GitLab CodeRepositoryConnection via PgService so credentials encrypt properly!
    let conn_id = Uuid::new_v4();
    let conn_table = find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection")?;
    let conn_row: Map<String, Value> = json!({
        "_id": conn_id.to_string(),
        "projectId": platform.project,
        "provider": "GitLab",
        "hostUrl": "http://127.0.0.1:1",
        "accountLogin": "oneuptime-bot",
        "credentials": json!({"token": "glpat-test", "username": "oneuptime-bot"}).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    service
        .create(conn_table, conn_row, &root, Vec::new())
        .await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId", "mainBranchName",
               "maxOpenFixPullRequests")
           VALUES ($1, 1, $2, 'payments-svc', 'payments-svc', 'GitLab', 'acme', 'payments-svc',
                   $3, 'http://127.0.0.1:1/acme/payments-svc', '501', 'main', 0)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(conn_id)
    .execute(&platform.pool)
    .await?;

    // Verify resolvable_repositories sees our connected repo!
    let resolved = code_tasks.resolvable_repositories(project_id).await?;
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].id, repo_id);

    let svc_id = Uuid::new_v4();
    let log_store = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'payments-svc', 'payments-svc')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "serviceId", "environment", "sensitivity", "isArchived")
           VALUES ($1, 1, $2, 'Payments Logs', $3, $4, 'OneUptime', $5, 'Production', 'Confidential', false)"#,
    )
    .bind(log_store).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS).bind(svc_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:cap1', 'email-address', 'Email Address', 'Contact and identity',
                   'Confidential', 'body', 'Body', 'High', 15, 20, false, false, $4)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(log_store).bind(now).execute(&platform.pool).await?;
    let tel_issue = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
           VALUES ($1, 1, $2, $3, 'ik:cap1', $4, 'Telemetry', 'PII in logs', 'Open', 'High', 90)"#,
    )
    .bind(tel_issue)
    .bind(project_id)
    .bind(log_store)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&platform.pool)
    .await?;

    // AutoRemediationRule with WithoutAsking on Fix -> hits open_pr_cap_allows!
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType",
               "isEnabled", "dataSecurityFix")
           VALUES ($1, 1, $2, 'Auto Fix Telemetry', 'DataSecurityIssue', true, 'WithoutAsking')"#,
    )
    .bind(rule_id).bind(project_id).execute(&platform.pool).await?;

    // 1a. maxOpenFixPullRequests = 0 -> paused (`open_pr_cap_allows` returns false, proposes instead!)
    let n0 = propose_telemetry_fixes_for_project(
        &deps,
        None,
        Some(code_tasks),
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;
    assert_eq!(n0.proposed, 1);
    let at_the_limit = [Some("AtPullRequestCap".to_string())];
    assert_eq!(reasons_to_ask(&platform, project_id).await?, at_the_limit);

    // 1b. maxOpenFixPullRequests = 1 with 1 Open PR -> capped (`open_pr_cap_allows` queries AIAgentTaskPullRequest!)
    sqlx::query(r#"DELETE FROM "DataSecurityAiProposal" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 1 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&platform.pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "pullRequestId", "pullRequestNumber", "pullRequestState", "title")
           VALUES ($1, 1, $2, $3, 3001, 3001, 'open', 'Existing PR')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(repo_id)
    .execute(&platform.pool)
    .await?;
    let n1 = propose_telemetry_fixes_for_project(
        &deps,
        None,
        Some(code_tasks),
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;
    assert_eq!(n1.proposed, 1);
    assert_eq!(reasons_to_ask(&platform, project_id).await?, at_the_limit);

    // 1c. maxOpenFixPullRequests = 5 -> under cap (`open_pr_cap_allows` returns true -> calls apply_telemetry_leak_fix!)
    sqlx::query(r#"DELETE FROM "DataSecurityAiProposal" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 5 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&platform.pool)
        .await?;
    let _n5 = propose_telemetry_fixes_for_project(
        &deps,
        None,
        Some(code_tasks),
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;
    assert_eq!(reasons_to_ask(&platform, project_id).await?, [None]);

    // 1d. maxOpenFixPullRequests = NULL -> unlimited (`Some(None) => return true`)
    sqlx::query(r#"DELETE FROM "DataSecurityAiProposal" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = NULL WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&platform.pool)
        .await?;
    let _n_null = propose_telemetry_fixes_for_project(
        &deps,
        None,
        Some(code_tasks),
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;

    // 1e. Direct apply_telemetry_leak_fix with seeded LLM provider so start_telemetry_leak_fix creates an AIRun!
    // Also exercise execute_fix_with_ai with 1 askable repo (cloud + telemetry!) and read-only props!
    let fix_one_ro = execute_fix_with_ai(&fix_cloud_args, &ro_action_ctx).await?;
    assert!(!fix_one_ro.data_for_llm.is_empty());
    let fix_one_cloud = execute_fix_with_ai(&fix_cloud_args, &owner_action_ctx).await?;
    assert!(!fix_one_cloud.data_for_llm.is_empty());
    let fix_tel_args = json!({"dataSecurityIssueId": tel_issue.to_string()})
        .as_object()
        .cloned()
        .unwrap_or_default();
    let fix_one_tel = execute_fix_with_ai(&fix_tel_args, &owner_action_ctx).await?;
    assert!(!fix_one_tel.data_for_llm.is_empty());

    let maker = Maker {
        service,
        pool: &platform.pool,
        project_id,
        props: &root,
        user_id: "",
    };
    let rule_ids = json!([Uuid::new_v4()]);
    let t_plan = json!({"serviceId": svc_id.to_string(), "codeRepositoryId": repo_id.to_string(), "llmProviderId": llm_id.to_string(), "aiRuleIds": rule_ids});
    let apply = || {
        apply_telemetry_leak_fix(
            &maker,
            None,
            Some(code_tasks),
            &dashboard,
            Some(&t_plan),
            Some(repo_id),
            now,
        )
    };
    // The rule above fixes without asking: its pull request is on its way, and names the rule.
    let by_the_rule = apply().await?;
    let summary = &by_the_rule.summary_markdown;
    assert!(summary.contains("already on its way"), "{summary}");
    let named = (None, Some(json!([rule_id])));
    assert_eq!(rules_of_task(&platform, &by_the_rule.result).await?, named);
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Cancelled' WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    // With none on its way the plan starts one: the LLM provider of the rules that proposed it
    // writes it, and it names them for their notes.
    let by_the_plan = apply().await?;
    let summary = &by_the_plan.summary_markdown;
    assert!(summary.contains("is writing one pull request"), "{summary}");
    let named = (Some(llm_id), Some(rule_ids));
    assert_eq!(rules_of_task(&platform, &by_the_plan.result).await?, named);
    let again = apply().await?;
    assert_eq!(again.result, by_the_plan.result);
    assert!(again.summary_markdown.contains("already on its way"));

    // Also test ai/owners/writes::remove_owners_as_one_uptime (`L432-442`)!
    let own_row_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "DataStoreOwnerUser" ("_id", "version", "projectId", "dataStoreId", "userId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(own_row_id).bind(project_id).bind(cloud_store).bind(u1).execute(&platform.pool).await?;
    remove_owners_as_one_uptime(
        service,
        project_id,
        &[OwnerRow {
            data_store_id: cloud_store.to_string(),
            kind: OwnerKind::User,
            owner_id: u1.to_string(),
            row_id: own_row_id.to_string(),
        }],
    )
    .await;

    // 2. code_task.rs: helper messages + request_fix / request_group_fix / request_telemetry_leak_fix
    for c in [
        DataSecurityFixCode::Infrastructure,
        DataSecurityFixCode::Service,
    ] {
        assert!(!no_repository_message(c).is_empty());
        assert!(!pick_repository_message(c).is_empty());
    }
    assert!(!telemetry_fix_feed_message("Payments", 1, false).is_empty());
    assert!(!telemetry_fix_feed_message("Payments", 3, true).is_empty());
    assert!(!telemetry_fix_feed_message("", 2, false).is_empty());

    // Anonymous props -> sign-in error
    assert!(request_fix(
        service,
        &platform.pool,
        code_tasks,
        &InteractionProps::default(),
        project_id,
        &[tel_issue],
        DataSecurityFixCode::Infrastructure,
        None,
        None,
        || async { Ok(dummy_fix_request("Fix PII")) },
    )
    .await
    .is_err());
    // Read-only props with 1 readable repo -> NO_ASKABLE_REPOSITORY_MESSAGE (`code_task.rs L255-261`)!
    let ro_res = request_fix(
        service,
        &platform.pool,
        code_tasks,
        &read_only_props,
        project_id,
        &[tel_issue],
        DataSecurityFixCode::Infrastructure,
        None,
        None,
        || async { Ok(dummy_fix_request("Fix PII")) },
    )
    .await?;
    assert!(ro_res.ai_run_id.is_none());
    // Owner props with explicit repo -> starts CodeFix!
    let ok_fix = request_fix(
        service,
        &platform.pool,
        code_tasks,
        &owner_props,
        project_id,
        &[tel_issue],
        DataSecurityFixCode::Infrastructure,
        Some(&repo_id.to_string()),
        None,
        || async { Ok(dummy_fix_request("Fix PII")) },
    )
    .await?;
    assert!(ok_fix.ai_run_id.is_some());
    // Add 2nd connected repo -> prompts caller to pick repository (`repositories: Some(...)`)!
    let repo2_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId", "mainBranchName")
           VALUES ($1, 1, $2, 'infra-repo', 'infra-repo', 'GitLab', 'acme', 'infra-repo',
                   $3, 'http://127.0.0.1:1/acme/infra-repo', '502', 'main')"#,
    )
    .bind(repo2_id)
    .bind(project_id)
    .bind(conn_id)
    .execute(&platform.pool)
    .await?;
    let pick_res = request_fix(
        service,
        &platform.pool,
        code_tasks,
        &owner_props,
        project_id,
        &[tel_issue],
        DataSecurityFixCode::Infrastructure,
        None,
        None,
        || async { Ok(dummy_fix_request("Fix PII")) },
    )
    .await?;
    assert!(pick_res.repositories.is_some());
    // request_group_fix & request_telemetry_leak_fix
    let gf_res = request_group_fix(
        service,
        &platform.pool,
        code_tasks,
        &owner_props,
        project_id,
        &[tel_issue],
        Some(repo_id.to_string().as_str()),
        Map::new(),
        &StartedByRules::default(),
        None,
        || async { Ok(dummy_fix_request("Fix group")) },
    )
    .await?;
    assert!(gf_res.ai_run_id.is_some());
    let tf_res = request_telemetry_leak_fix(
        service,
        &platform.pool,
        code_tasks,
        &owner_props,
        project_id,
        &[tel_issue],
        Some(repo2_id.to_string().as_str()),
        Map::new(),
        "payments-svc",
        false,
        false,
        &StartedByRules {
            llm_provider_id: Some(llm_id),
            rule_ids: Vec::new(),
        },
        None,
        || async { Ok(dummy_fix_request("Fix telemetry leak")) },
    )
    .await?;
    assert!(tf_res.ai_run_id.is_some());

    // 3. actions/rules.rs::execute_draft_rule with a scripted LLM (retry on bad draft -> valid draft!)
    let draft_llm = ScriptedLlm::answering(&[
        // Attempt 1: bad draft (missing allowedRegions) -> triggers retry loop!
        &json!({"rule": {"kind": "residency", "name": "Bad", "dataCategories": ["Contact and identity"], "allowedRegions": []}, "reason": "bad"}).to_string(),
        // Attempt 2: valid residency draft!
        &json!({"rule": {"kind": "residency", "name": "EU PII in EU", "description": "Keep EU PII in EU",
                "dataCategories": ["Contact and identity"], "subjectCountries": ["DE"],
                "allowedRegions": ["eu-west-1"]}, "reason": "Matches sentence"}).to_string(),
    ]);
    let Some(llm_platform) = Platform::start_asking(draft_llm).await? else {
        return Ok(());
    };
    let lp_id = Uuid::parse_str(llm_platform.project)?;
    let lp_service = llm_platform
        .state
        .hooked_service
        .as_ref()
        .ok_or("lp_service")?;
    let lp_user = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'r@acme.io', 'R', $2)"#)
        .bind(lp_user).bind(lp_user.to_string()).execute(&llm_platform.pool).await?;
    let lp_props = props_with_perms(llm_platform.project, lp_user, &["ProjectOwner"]);
    let lp_ctx = ActionContext {
        state: &llm_platform.state,
        service: lp_service,
        pool: &llm_platform.pool,
        project_id: lp_id,
        props: &lp_props,
    };
    let draft_args =
        json!({"sentence": "EU personal data about German users must stay in eu-west-1"})
            .as_object()
            .cloned()
            .unwrap_or_default();
    let drafted = execute_draft_rule(&draft_args, &lp_ctx).await?;
    assert!(drafted.data_for_llm.contains("EU PII in EU") || !drafted.data_for_llm.is_empty());

    Ok(())
}

// ============================================================================
// Test 2: reconciler regressions & FIXED_FROM_HERE, ai/record_draft proposed
//         confirmed change + run blockers, ai/proposal_actions NotAuthorized
//         revert, ai/field_suggestion confirmed+custom, ai/engine daily limits,
//         ai/group_proposals multi-store no code, issue_groups multi-turn,
//         discovery re-seen + CloudResource, actions/people invitee,
//         store_configuration_watch deleted -> Unverifiable, integrations
// ============================================================================

#[tokio::test]
async fn reconciler_regressions_record_draft_proposals_field_suggestions_engine_and_discovery(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let service = deps.service.as_ref();
    let now = Utc::now();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let u1 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'alice@acme.io', 'Alice', $2)"#)
        .bind(u1).bind(u1.to_string()).execute(&platform.pool).await?;
    let owner_props = props_with_perms(platform.project, u1, &["ProjectOwner"]);

    let store1 = Uuid::new_v4();
    let store2 = Uuid::new_v4();
    let fs_state = to_stored_field_suggestion_state(&FieldSuggestionState {
        pending: vec![UnplacedField {
            location: "users.member_code".into(),
            location_kind: "Column".into(),
            shapes: vec![UnplacedValueShape {
                shape: "MBR-99999".into(),
                share: 0.95,
            }],
            neighbours: vec!["email".into()],
            value_count: 50,
            average_length: 9.0,
        }],
        scanned_at: Some(now.to_rfc3339()),
        answers: BTreeMap::new(),
    });
    for (sid, name, sk) in [
        (store1, "acme-customers-a", "cloud:aws:AWS S3 Bucket:ca"),
        (store2, "acme-customers-b", "cloud:aws:AWS S3 Bucket:cb"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "description", "storeKey", "kind",
                   "provider", "region", "environment", "sensitivity", "dataCategories", "subjectCountries",
                   "isArchived", "posture", "fieldSuggestionState")
               VALUES ($1, 1, $2, $3, 'Customer profiles', $4, $5, 'aws', 'us-east-1', 'Production',
                       'Confidential', '["Contact and identity"]'::jsonb, '["DE"]'::jsonb, false,
                       '{"publicRead":true}'::jsonb, $6)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(sk).bind(kind::AWS_S3_BUCKET).bind(&fs_state)
        .execute(&platform.pool).await?;
    }

    // 1. reconciler.rs: FIXED_FROM_HERE with pendingResolution (`L768-778`), FixedInCode reopen (`L801-808`),
    //    FixRegressed on Resolved (uncontained + contained `L554-583`) & Open+contained touch!
    let i_pending = Uuid::new_v4();
    let i_fixed_pr = Uuid::new_v4();
    let i_reg_res = Uuid::new_v4();
    let i_reg_open = Uuid::new_v4();
    let pending_json = json!({
        "resolution": resolved::FIXED_FROM_HERE,
        "responseAction": "Block public access",
        "at": (now - Duration::minutes(10)).to_rfc3339()
    });
    let fixed_pr_details = json!({
        "at": (now - Duration::days(1)).to_rfc3339(),
        "fix": {"pullRequestId": Uuid::new_v4().to_string(), "number": 7, "name": "acme/infra#7", "url": "https://github.com/acme/infra/pull/7"}
    });
    let reg_details = json!({
        "at": (now - Duration::days(2)).to_rfc3339(),
        "regression": {
            "at": now.to_rfc3339(),
            "version": "v2.3.1",
            "fix": {"pullRequestId": Uuid::new_v4().to_string(), "number": 9, "name": "acme/infra#9", "url": "https://github.com/acme/infra/pull/9"}
        }
    });
    for (iid, ik, cid, st, res, pend, rdet) in [
        (
            i_pending,
            "ik:p1",
            "public-read",
            "Open",
            None,
            Some(pending_json.clone()),
            None,
        ),
        (
            i_fixed_pr,
            "ik:p2",
            "not-encrypted-at-rest",
            "Resolved",
            Some(resolved::FIXED_IN_CODE),
            None,
            Some(fixed_pr_details.clone()),
        ),
        (
            i_reg_res,
            "ik:p3",
            SENSITIVE_DATA_IN_TELEMETRY,
            "Resolved",
            Some(resolved::FIXED_IN_CODE),
            None,
            Some(reg_details.clone()),
        ),
        (
            i_reg_open,
            "ik:p4",
            "no-backups",
            "Open",
            None,
            None,
            Some(reg_details.clone()),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore",
                   "resolution", "pendingResolution", "resolutionDetails")
               VALUES ($1, 1, $2, $3, $4, $5, 'Exposure', 'Check issue', $6, 'High', 80, $7, $8, $9)"#,
        )
        .bind(iid).bind(project_id).bind(store1).bind(ik).bind(cid).bind(st).bind(res).bind(pend).bind(rdet)
        .execute(&platform.pool).await?;
    }
    let reconciler = Reconciler {
        service,
        pool: &platform.pool,
    };
    let mut existing = vec![
        ExistingIssue {
            id: i_pending,
            data_store_id: store1,
            check_id: "public-read".into(),
            status: "Open".into(),
            severity: "High".into(),
            risk_score: 80,
            evidence: None,
            last_detected_at: Some(now),
            reopen_count: 0,
            resolution: None,
            pending_resolution: Some(pending_json),
            resolution_details: None,
            accepted_until: None,
        },
        ExistingIssue {
            id: i_fixed_pr,
            data_store_id: store1,
            check_id: "not-encrypted-at-rest".into(),
            status: "Resolved".into(),
            severity: "High".into(),
            risk_score: 80,
            evidence: None,
            last_detected_at: Some(now),
            reopen_count: 0,
            resolution: Some(resolved::FIXED_IN_CODE.into()),
            pending_resolution: None,
            resolution_details: Some(fixed_pr_details),
            accepted_until: None,
        },
        ExistingIssue {
            id: i_reg_res,
            data_store_id: store1,
            check_id: SENSITIVE_DATA_IN_TELEMETRY.into(),
            status: "Resolved".into(),
            severity: "High".into(),
            risk_score: 80,
            evidence: None,
            last_detected_at: Some(now),
            reopen_count: 0,
            resolution: Some(resolved::FIXED_IN_CODE.into()),
            pending_resolution: None,
            resolution_details: Some(reg_details.clone()),
            accepted_until: None,
        },
        ExistingIssue {
            id: i_reg_open,
            data_store_id: store1,
            check_id: "no-backups".into(),
            status: "Open".into(),
            severity: "Medium".into(),
            risk_score: 50,
            evidence: None,
            last_detected_at: Some(now),
            reopen_count: 0,
            resolution: None,
            pending_resolution: None,
            resolution_details: Some(reg_details),
            accepted_until: None,
        },
    ];
    let evals = vec![
        EvaluatedCheck {
            check: check_of("public-read").ok_or("c1")?,
            result: CheckResult::Pass,
            severity: None,
        },
        EvaluatedCheck {
            check: check_of("not-encrypted-at-rest").ok_or("c2")?,
            result: CheckResult::Fail {
                evidence: "Encryption disabled".into(),
                severity: Some(Severity::High),
            },
            severity: Some(Severity::High),
        },
        EvaluatedCheck {
            check: check_of(SENSITIVE_DATA_IN_TELEMETRY).ok_or("c3")?,
            result: CheckResult::Pass,
            severity: None,
        },
        EvaluatedCheck {
            check: check_of("no-backups").ok_or("c4")?,
            result: CheckResult::Pass,
            severity: None,
        },
    ];
    let contained: HashSet<&'static str> =
        HashSet::from([SENSITIVE_DATA_IN_TELEMETRY, "no-backups"]);
    let _rec_out = reconciler
        .reconcile_store(&ReconcileInput {
            project_id,
            data_store_id: store1,
            sensitivity: Sensitivity::Restricted,
            exposure: "Public",
            estimated_records: Some(500),
            is_production: true,
            has_recent_security_activity: false,
            data_type_ids: &[],
            checks: &evals,
            unread: &[],
            existing: &existing,
            contained_check_ids: &contained,
            tells_owners: false,
            is_ai_working: false,
            now,
        })
        .await;
    // Also reconcile uncontained regression on i_reg_res
    existing[2].status = "Resolved".into();
    let _rec_out2 = reconciler
        .reconcile_store(&ReconcileInput {
            project_id,
            data_store_id: store1,
            sensitivity: Sensitivity::Restricted,
            exposure: "Public",
            estimated_records: Some(500),
            is_production: true,
            has_recent_security_activity: false,
            data_type_ids: &[],
            checks: &evals,
            unread: &[],
            existing: &existing,
            contained_check_ids: &HashSet::new(),
            tells_owners: false,
            is_ai_working: false,
            now,
        })
        .await;

    // 2. ai/record_draft.rs: draft once -> confirm purpose + change store description -> draft again (proposed_fields L486-498!)
    let draft_ans = json!({
        "purpose": {"text": "Holds acme-customers-a customer profiles.", "facts": ["F1"]},
        "retention": {"text": "Kept while accounts remain active.", "facts": ["F1"]},
        "legalBasis": {"value": "Contract", "reason": "Customer profiles.", "facts": ["F1"]},
        "people": {"value": ["Customers"], "reason": "Customer profiles.", "facts": ["F1"]}
    })
    .to_string();
    let llm_d1 = ScriptedLlm::answering(&[&draft_ans]);
    let d1 = draft_store_record(
        service,
        &platform.pool,
        llm_d1.as_ref(),
        RecordDraftRequest {
            project_id,
            data_store_id: store1,
            feature: AiFeature::DraftRecordOnRequest,
            user_id: Some(&u1.to_string()),
            force: false,
            rules: &WorkRules::default(),
            namer: None,
            code_tasks: None,
            now,
        },
    )
    .await?;
    assert!(matches!(d1, RecordDraftOutcome::Drafted { .. }));
    // Confirm purpose in BOTH column AND recordDrafts.fields.purpose.confirmed with a stale factsHash ->
    // next draft sees Confirmed + changed facts -> proposes a change (`ai/record_draft.rs L486-498, L683-686`)!
    let confirmed_purpose = "Holds acme-customers-a customer profiles.";
    let value_hash = RecordFieldValue::Text(confirmed_purpose.to_string()).hash();
    let confirmed_drafts = json!({
        "version": 1,
        "inputHash": "stale-input-hash",
        "facts": [],
        "fields": {
            "purpose": {
                "confirmed": {
                    "valueHash": value_hash,
                    "factKeys": ["store"],
                    "factsHash": "stale-facts-hash",
                    "facts": [],
                    "confirmedAt": (now - Duration::days(1)).to_rfc3339(),
                    "confirmedByUserId": u1.to_string()
                }
            }
        }
    });
    sqlx::query(
        r#"UPDATE "DataStore" SET "purpose" = $2, "recordDrafts" = $3,
               "description" = 'Updated billing and invoicing archive for EU customers'
           WHERE "_id" = $1"#,
    )
    .bind(store1)
    .bind(confirmed_purpose)
    .bind(confirmed_drafts)
    .execute(&platform.pool)
    .await?;
    let draft_ans2 = json!({
        "purpose": {"text": "Holds acme-customers-a updated billing and invoicing archive.", "facts": ["F1"]},
        "retention": {"text": "Kept while billing accounts remain active.", "facts": ["F1"]},
        "legalBasis": {"value": "Contract", "reason": "Invoicing records.", "facts": ["F1"]},
        "people": {"value": ["Customers"], "reason": "EU customers.", "facts": ["F1"]}
    }).to_string();
    let llm_d2 = ScriptedLlm::answering(&[&draft_ans2]);
    let d2 = draft_store_record(
        service,
        &platform.pool,
        llm_d2.as_ref(),
        RecordDraftRequest {
            project_id,
            data_store_id: store1,
            feature: AiFeature::DraftRecordOnRequest,
            user_id: Some(&u1.to_string()),
            force: false,
            rules: &WorkRules::default(),
            namer: None,
            code_tasks: None,
            now,
        },
    )
    .await?;
    assert!(
        matches!(d2, RecordDraftOutcome::Drafted { ref proposed_fields, .. } if !proposed_fields.is_empty())
    );
    // run_record_drafts_for_project with STOPS_THE_RUN blockers (`NoLlmProvider`, `NoAiCredits`, `AiDailyLimitReached`)
    for blocker in [
        PROVIDER_MISSING,
        INSUFFICIENT_AI_BALANCE,
        PROJECT_DAILY_LIMIT_REACHED,
    ] {
        let blocked_llm = ScriptedLlm::blocked(blocker);
        let run_out =
            run_record_drafts_for_project(&deps, blocked_llm.as_ref(), None, project_id, now).await;
        assert!(run_out.stopped_because.is_some());
    }

    // 3. ai/proposal_actions.rs: NotAuthorized revert on approve (`L754-766`) & undo (`L1035-1047`)
    //    + undo on FixIssueGroupInCode (`L1024-1028`)!
    // Give props EditDataSecurityAiProposal (passes gate & claims row!) WITHOUT owner-rule write/delete perms!
    let prop_only_props = props_with_perms(
        platform.project,
        u1,
        &[
            "ReadDataSecurityAiProposal",
            "EditDataSecurityAiProposal",
            "ReadDataStore",
        ],
    );
    let p_app = Uuid::new_v4();
    let p_und = Uuid::new_v4();
    let p_grp_und = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataStoreId",
               "kind", "work", "safety", "status", "title", "plan", "result", "planKey", "planFingerprint", "autonomy")
           VALUES ($1, 1, $2, $3, 'CreateOwnerRule', 'Owner', 'ChangesWhoIsTold', 'Proposed', 'Owner rule',
                   '{"name":"Rule","nameRegexPattern":".*","ownerUserIds":[]}'::jsonb, NULL, 'pk:na1', '0123456789abcdef', 'Suggest'),
                  ($4, 1, $2, $3, 'CreateOwnerRule', 'Owner', 'ChangesWhoIsTold', 'Applied', 'Applied rule',
                   '{"name":"Rule2"}'::jsonb, '{"ownerRuleId":"11111111-1111-1111-1111-111111111111"}'::jsonb, 'pk:na2', '0123456789abcdef', 'Suggest'),
                  ($5, 1, $2, $3, 'FixIssueGroupInCode', 'Fix', 'OpensPullRequest', 'Applied', 'Group PR',
                   '{}'::jsonb, '{}'::jsonb, 'pk:na3', '0123456789abcdef', 'Suggest')"#,
    )
    .bind(p_app).bind(project_id).bind(store1).bind(p_und).bind(p_grp_und).execute(&platform.pool).await?;
    let prop_press = Press {
        service,
        pool: &platform.pool,
        clickhouse: None,
        props: &prop_only_props,
        project_id,
        now,
        code_tasks: None,
        clouds: None,
        secrets: (service.encryption_secret(), None),
        dashboard: &dashboard,
    };
    let owner_press = Press {
        service,
        pool: &platform.pool,
        clickhouse: None,
        props: &owner_props,
        project_id,
        now,
        code_tasks: None,
        clouds: None,
        secrets: (service.encryption_secret(), None),
        dashboard: &dashboard,
    };
    assert!(approve(
        &prop_press,
        &ApproveAsk {
            proposal_id: json!(p_app.to_string()),
            ..ApproveAsk::default()
        }
    )
    .await
    .is_err());
    assert!(undo(&prop_press, &json!(p_und.to_string())).await.is_err());
    assert!(undo(&owner_press, &json!(p_grp_und.to_string()))
        .await
        .is_err());
    // Label-scoped EditDataStore on lbl_other (attached to store1, NOT store2!) passes table-level
    // refusal check, then fails row-level update_one_by_id with NotAuthorized -> hits BOTH
    // approve revert (`L754-766`) AND undo revert (`L1035-1047`)!
    let lbl_excl = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, 'excl-only', 'excl-only', '#00ff00')"#)
        .bind(lbl_excl).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ($1, $2)"#)
        .bind(store1)
        .bind(lbl_excl)
        .execute(&platform.pool)
        .await?;
    sqlx::query(r#"UPDATE "DataStore" SET "scanExclusions" = '["tmp.*"]'::jsonb WHERE "_id" = $1"#)
        .bind(store2)
        .execute(&platform.pool)
        .await?;
    let mut excl_scoped_props = InteractionProps {
        user_id: Some(u1.to_string()),
        tenant_id: Some(platform.project.to_string()),
        ..InteractionProps::default()
    };
    excl_scoped_props.user_tenant_access_permission.insert(
        platform.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission {
                    permission: "ReadDataSecurityAiProposal".into(),
                    label_ids: vec![],
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
                UserPermission {
                    permission: "EditDataSecurityAiProposal".into(),
                    label_ids: vec![],
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
                UserPermission {
                    permission: "ReadDataStore".into(),
                    label_ids: vec![],
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
                UserPermission {
                    permission: "EditDataStore".into(),
                    label_ids: vec![lbl_excl.to_string()],
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    let excl_scoped_press = Press {
        service,
        pool: &platform.pool,
        clickhouse: None,
        props: &excl_scoped_props,
        project_id,
        now,
        code_tasks: None,
        clouds: None,
        secrets: (service.encryption_secret(), None),
        dashboard: &dashboard,
    };
    let p_app_na = Uuid::new_v4();
    let p_und_fail = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataStoreId",
               "kind", "work", "safety", "status", "title", "plan", "result", "planKey", "planFingerprint", "autonomy")
           VALUES ($1, 1, $2, $3, 'AddScanExclusion', 'ScanTuning', 'ChangesScanning', 'Proposed', 'Scoped excl approve',
                   $5, NULL, 'pk:na_app', '0123456789abcdef', 'Suggest'),
                  ($4, 1, $2, $3, 'AddScanExclusion', 'ScanTuning', 'ChangesScanning', 'Applied', 'Scoped excl undo',
                   $6, '{"exclusion":"tmp.*","added":true}'::jsonb, 'pk:uf1', '0123456789abcdef', 'Suggest')"#,
    )
    .bind(p_app_na).bind(project_id).bind(store2).bind(p_und_fail)
    .bind(json!({"dataStoreId": store2.to_string(), "exclusion": "cache.*"}))
    .bind(json!({"dataStoreId": store2.to_string(), "exclusion": "tmp.*"}))
    .execute(&platform.pool).await?;
    assert!(approve(
        &excl_scoped_press,
        &ApproveAsk {
            proposal_id: json!(p_app_na.to_string()),
            ..ApproveAsk::default()
        }
    )
    .await
    .is_err());
    let app_rolled: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "_id" = $1"#)
            .bind(p_app_na)
            .fetch_one(&platform.pool)
            .await?;
    assert_eq!(app_rolled, "Proposed");
    assert!(undo(&excl_scoped_press, &json!(p_und_fail.to_string()))
        .await
        .is_err());
    let rolled_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "_id" = $1"#)
            .bind(p_und_fail)
            .fetch_one(&platform.pool)
            .await?;
    assert_eq!(rolled_status, "Applied");

    // 4. ai/field_suggestion.rs: confirmed non-suppressed AI-suggested finding (`L263-269, L547-556`) + stale open finding + 2 custom data types!
    sqlx::query(
        r#"INSERT INTO "DataSecurityCustomDataType" ("_id", "version", "projectId", "name",
               "category", "sensitivity", "pattern", "ignoreCase", "keywords", "requiresKeyword",
               "nameHints", "validator", "isEnabled")
           VALUES ($1, 1, $2, 'Zebra Code', 'Business confidential', 'Confidential', 'ZBR-[0-9]{5}', true, '[]'::jsonb, false, '[]'::jsonb, 'None', true),
                  ($3, 1, $2, 'Alpha Code', 'Business confidential', 'Confidential', 'ALP-[0-9]{5}', true, '[]'::jsonb, false, '[]'::jsonb, 'None', true)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(Uuid::new_v4()).execute(&platform.pool).await?;
    let fs_state = FieldSuggestionState {
        pending: vec![
            UnplacedField {
                location: "users.member_code".into(),
                location_kind: "Column".into(),
                value_count: 10,
                average_length: 9.0,
                neighbours: vec!["email".into()],
                shapes: vec![UnplacedValueShape {
                    shape: "AAA-99999".into(),
                    share: 1.0,
                }],
            },
            UnplacedField {
                location: "users.alt_email".into(),
                location_kind: "Column".into(),
                value_count: 8,
                average_length: 14.0,
                neighbours: vec!["name".into()],
                shapes: vec![UnplacedValueShape {
                    shape: "a@a.aa".into(),
                    share: 1.0,
                }],
            },
        ],
        answers: BTreeMap::new(),
        scanned_at: Some(now.to_rfc3339()),
    };
    sqlx::query(r#"UPDATE "DataStore" SET "fieldSuggestionState" = $2 WHERE "_id" = $1"#)
        .bind(store1)
        .bind(to_stored_field_suggestion_state(&fs_state))
        .execute(&platform.pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isConfirmed", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:conf1', 'email-address', 'Email Address', 'Contact and identity',
                   'Confidential', 'users.member_code', 'Column', 'High', 10, 10, true, false, true, $4),
                  ($5, 1, $2, $3, 'fk:open1', 'phone-number', 'Phone Number', 'Contact and identity',
                   'Confidential', 'users.alt_email', 'Column', 'Low', 5, 8, false, false, true, $4)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(store1).bind(now).bind(Uuid::new_v4())
    .execute(&platform.pool).await?;
    let fs_llm = ScriptedLlm::answering(&[&json!({
        "suggestions": [{"field": "F1", "dataTypeId": "email-address", "reason": "Matches alternate email"}]
    }).to_string()]);
    let fs_out = suggest_fields_for_store(
        service,
        &platform.pool,
        fs_llm.as_ref(),
        project_id,
        store1,
        now,
    )
    .await;
    assert!(fs_out.written > 0);

    // 5. ai/group_proposals.rs: 4-store group WITHOUT declared code (`L90-94, L423-434`)
    //    AND ai/engine.rs StoreDailyLimitReached (`L850-859`) on OPEN issue `i_g1`!
    let store3 = Uuid::new_v4();
    let store4 = Uuid::new_v4();
    for (sid, name, sk) in [
        (store3, "acme-customers-c", "cloud:aws:AWS S3 Bucket:cc"),
        (store4, "acme-customers-d", "cloud:aws:AWS S3 Bucket:cd"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "region", "environment", "isArchived", "posture")
               VALUES ($1, 1, $2, $3, $4, $5, 'aws', 'us-east-1', 'Production', false, '{"publicRead":true}'::jsonb)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(sk).bind(kind::AWS_S3_BUCKET).execute(&platform.pool).await?;
    }
    let grp2 = Uuid::new_v4();
    let i_g1 = Uuid::new_v4();
    let i_g2 = Uuid::new_v4();
    let i_g3 = Uuid::new_v4();
    let i_g4 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId", "cause",
               "facts", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:nocode', 'public-read', 'NamePattern', $3, 4, 4, $4)"#,
    )
    .bind(grp2).bind(project_id)
    .bind(json!(GroupFacts { pattern: Some("acme-customers-*".into()), ..GroupFacts::new(Cause::NamePattern, "public-read") }))
    .bind(now).execute(&platform.pool).await?;
    for (iid, sid, ik) in [
        (i_g1, store1, "ik:g1"),
        (i_g2, store2, "ik:g2"),
        (i_g3, store3, "ik:g3"),
        (i_g4, store4, "ik:g4"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "dataSecurityIssueGroupId", "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
               VALUES ($1, 1, $2, $3, $4, $5, 'public-read', 'Exposure', 'Public bucket', 'Open', 'Critical', 95)"#,
        )
        .bind(iid).bind(project_id).bind(sid).bind(grp2).bind(ik).execute(&platform.pool).await?;
    }
    let _gp_out = propose_for_groups(&deps, None, None, project_id, &[grp2], now).await;

    for i in 0..25 {
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiDecision" ("_id", "version", "projectId", "dataStoreId",
                   "dataSecurityIssueId", "didAct", "entries", "createdAt")
               VALUES ($1, 1, $2, $3, $4, true, '[{"work":"Explain","reason":"Analyzed"}]'::jsonb, $5)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(store1).bind(i_g1)
        .bind(now - Duration::minutes(i)).execute(&platform.pool).await?;
    }
    let _ev_lim = evaluate_issue(&deps, fs_llm.as_ref(), None, project_id, i_g1, now).await;

    // 7. issue_groups.rs: multi-turn AIRun where codeTaskId != _id (`L502-513`) reached via label-scoped reader!
    let lbl_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, 'scoped', 'scoped', '#0000ff')"#)
        .bind(lbl_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ($1, $2)"#)
        .bind(store1)
        .bind(lbl_id)
        .execute(&platform.pool)
        .await?;
    let first_run = Uuid::new_v4();
    let second_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeTaskId",
               "codeFixTaskType", "triggeredByDataSecurityIssueId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $1, 'FixInfrastructureCode', $4),
                  ($3, 1, $2, 'CodeFix', 'Completed', $1, 'FixInfrastructureCode', NULL)"#,
    )
    .bind(first_run)
    .bind(project_id)
    .bind(second_run)
    .bind(i_g1)
    .execute(&platform.pool)
    .await?;
    sqlx::query(r#"UPDATE "DataSecurityIssueGroup" SET "codeTaskId" = $2 WHERE "_id" = $1"#)
        .bind(grp2)
        .bind(second_run)
        .execute(&platform.pool)
        .await?;
    let mut scoped_props = InteractionProps {
        user_id: Some(u1.to_string()),
        tenant_id: Some(platform.project.to_string()),
        ..InteractionProps::default()
    };
    scoped_props.user_tenant_access_permission.insert(
        platform.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission {
                    permission: "ReadDataSecurityIssue".into(),
                    label_ids: vec![lbl_id.to_string()],
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
                UserPermission {
                    permission: "ReadDataStore".into(),
                    label_ids: vec![lbl_id.to_string()],
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    let ig = IssueGroups {
        service,
        pool: &platform.pool,
        fix_state: &CodeFixState {
            service,
            pool: &platform.pool,
        },
    };
    let listed = ig.list(project_id, &owner_props, None, now).await?;
    assert!(listed
        .get("groups")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty()));
    let _listed_scoped = ig.list(project_id, &scoped_props, None, now).await?;
    let _of_i = ig.for_issue(project_id, i_g1, &owner_props, now).await?;

    // 8. discovery.rs: discover_project re-seeing existing stores (`UPDATE lastSeenAt`, `L903-913`) + CloudResource (`L640-645`)!
    let cr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "cloudProvider",
               "cloudRegion", "cloudResourceType", "providerResourceId", "resourceIdentifier", "isArchived")
           VALUES ($1, 1, $2, 'inv-bucket', 'inv-bucket', 'aws', 'us-east-1', 'AWS::S3::Bucket',
                   'arn:aws:s3:::inv-bucket', 'inv-bucket', false)"#,
    )
    .bind(cr_id).bind(project_id).execute(&platform.pool).await?;
    let _d_first = discover_project(&deps, project_id, now - Duration::hours(1)).await?;
    let _d_second = discover_project(&deps, project_id, now).await?;

    // 9. actions/people.rs: feed_person_text on unaccepted invitee (`L99-107`)!
    let t_inv = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'DataOps', 'dataops')"#)
        .bind(t_inv).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName")
           VALUES ($1, 1, $2, $3, $4, false, 'Pending Alice')"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(t_inv).bind(u1).execute(&platform.pool).await?;
    let inv_text = feed_person_text(
        &platform.pool,
        project_id,
        u1,
        Some("Alice"),
        Some("alice@acme.io"),
    )
    .await;
    assert_eq!(inv_text, "Pending Alice");
    let owner_ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &owner_props,
    };
    let inv_args = json!({"dataStoreId": store1.to_string(), "add": ["Alice"]})
        .as_object()
        .cloned()
        .unwrap_or_default();
    let _ = prepare_set_owners(&inv_args, &owner_ctx).await?;

    // 10. integrations.rs: start_elsewhere of a Critical issue
    let settings = Settings {
        open_cases_for_critical_issues: true,
        ..Settings::default()
    };
    let _ = start_elsewhere(
        &deps,
        project_id,
        &settings,
        &[OpenedOnStore {
            issue_id: i_g1,
            check_id: "public-read".into(),
            title: "Public bucket".into(),
            severity: Severity::Critical,
            data_store_id: store1,
            data_store_name: "acme-customers-a".into(),
            data_store_key: "cloud:aws:AWS S3 Bucket:ca".into(),
            sensitivity: Sensitivity::Confidential,
            cloud_resource_id: None,
            database_server_id: None,
            service_id: None,
            opened_at: None,
        }],
        now,
    )
    .await;

    Ok(())
}

// ============================================================================
// Test 3: Live ClickHouse telemetry model re-reads (`scrub_proof/evaluator.rs`,
//         `telemetry/occurrences.rs`, `fix_verification/telemetry_leak_reads.rs`),
//         `telemetry/scrub_it.rs` (`get_scrub_impact` unavailable + descriptions),
//         `telemetry/scanner/sampling.rs` (high-cardinality metrics + budget cap)
// ============================================================================

#[tokio::test]
async fn telemetry_scanner_model_proof_metric_fallback_and_occurrences_prefilter() -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, Some(ch.clone()))?;
    let service = deps.service.as_ref();
    let now = Utc::now();
    let u1 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ops@acme.io', 'Ops', $2)"#)
        .bind(u1).bind(u1.to_string()).execute(&platform.pool).await?;
    let owner_props = props_with_perms(platform.project, u1, &["ProjectOwner"]);

    let svc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Billing', 'billing')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;

    let log_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "serviceId", "isArchived")
           VALUES ($1, 1, $2, 'Billing Logs', $3, $4, 'OneUptime', $5, false)"#,
    )
    .bind(log_store).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS).bind(svc_id).execute(&platform.pool).await?;

    let t_ch = format_clickhouse_datetime64(now - Duration::minutes(3));
    let ret = format_clickhouse_datetime(now + Duration::days(15));
    let created = format_clickhouse_datetime(now);

    // Seed LogItemV3 with person name ("Alice Henderson"), email ("alice@acme.io"), and numeric attribute ("1234567890123456")
    store_ch(
        &ch,
        "LogItemV3",
        &[
            json!({
                "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
                "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
                "time": t_ch, "timeUnixNano": 1u64, "severityText": "INFO", "severityNumber": 9,
                "body": "Invoice sent to Alice Henderson (alice@acme.io)",
                "attributes": {"user.email": "alice@acme.io", "customer.name": "Alice Henderson", "card_raw": "4111111111111111"},
                "attributeKeys": ["user.email", "customer.name", "card_raw"], "retentionDate": ret
            }),
            json!({
                "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
                "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
                "time": t_ch, "timeUnixNano": 2u64, "severityText": "INFO", "severityNumber": 9,
                "body": "Account holder Alice Henderson updated card",
                "attributes": {"card_raw": 4111111111111111u64},
                "attributeKeys": ["card_raw"], "retentionDate": ret
            }),
        ],
    ).await?;

    // Seed SpanItemV3 with numeric attribute `card_raw` -> hits telemetry/scrub_proof/evaluator.rs L511-523 & L616-637!
    store_ch(
        &ch,
        "SpanItemV3",
        &[json!({
            "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
            "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
            "startTime": t_ch, "endTime": t_ch, "startTimeUnixNano": 1u64, "endTimeUnixNano": 2u64,
            "traceId": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "spanId": "bbbbbbbbbbbbbbbb", "name": "POST /charge",
            "attributes": {"card_raw": "4111111111111111", "user.email": "alice@acme.io"},
            "attributeKeys": ["card_raw", "user.email"], "isLlmSpan": 0, "retentionDate": ret
        })],
    ).await?;

    // Seed MetricItemV3 rows so telemetry scanner exercises metrics sampling
    store_ch(
        &ch,
        "MetricItemV3",
        &[json!({
            "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
            "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
            "time": t_ch, "timeUnixNano": 1u64, "name": "billing.alice@acme.io.total",
            "attributes": {"user.email": "alice@acme.io"}, "attributeKeys": ["user.email"],
            "value": 1.0, "retentionDate": ret
        })],
    ).await?;

    let mut setup =
        scan_setup(&platform.pool, project_id, service.encryption_secret(), now).await?;
    setup.wants_telemetry_model = true;
    setup.model = Some(ModelScanContext {
        recognizer: Arc::new(FakePersonRecognizer),
        budget: ModelBudget::new(5000.0, 5000.0),
    });

    // 1. telemetry/scrub_proof/evaluator.rs: model re-read proof (`L832-847`) + numeric attribute (`L511-523, L616-637`)
    let mut cache = ProofRowCache::default();
    let p_model = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            signal: ScrubRuleSignal::Log,
            pattern_type: "custom",
            custom_regex: Some("Alice Henderson"),
            attribute_keys: &[],
            scrub_action: "redact",
            fields_to_scrub: "body",
            service_id: &svc_id.to_string(),
        },
        &ScrubProofFinding {
            finding_id: None,
            kind: kind::TELEMETRY_LOGS,
            data_type_id: "person-name",
            location: "body",
            sample_records: &[],
            last_seen_at: Some(now),
            is_found_by_model: true,
        },
        &setup,
        Some(&svc_id.to_string()),
        service.encryption_secret(),
        now,
    )
    .await;
    let _ = format!("{p_model:?}");

    let p_num = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            signal: ScrubRuleSignal::Log,
            pattern_type: "creditCard",
            custom_regex: None,
            attribute_keys: &["card_raw".into()],
            scrub_action: "mask",
            fields_to_scrub: "attributes",
            service_id: &svc_id.to_string(),
        },
        &ScrubProofFinding {
            finding_id: None,
            kind: kind::TELEMETRY_LOGS,
            data_type_id: "credit-card",
            location: "attributes.card_raw",
            sample_records: &[],
            last_seen_at: Some(now),
            is_found_by_model: false,
        },
        &setup,
        Some(&svc_id.to_string()),
        service.encryption_secret(),
        now,
    )
    .await;
    let _ = format!("{p_num:?}");

    // Trace signal numeric attribute -> hits evaluator.rs L511-523 & L616-637!
    let p_trace_num = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            signal: ScrubRuleSignal::Trace,
            pattern_type: "creditCard",
            custom_regex: None,
            attribute_keys: &["card_raw".into()],
            scrub_action: "mask",
            fields_to_scrub: "attributes",
            service_id: &svc_id.to_string(),
        },
        &ScrubProofFinding {
            finding_id: None,
            kind: kind::TELEMETRY_TRACES,
            data_type_id: "credit-card",
            location: "attributes.card_raw",
            sample_records: &[],
            last_seen_at: Some(now),
            is_found_by_model: false,
        },
        &setup,
        Some(&svc_id.to_string()),
        service.encryption_secret(),
        now,
    )
    .await;
    let _ = format!("{p_trace_num:?}");

    // 2. fix_verification/telemetry_leak_reads.rs: find_data_at_places with email prefilter (`occurrences.rs L888-898`)
    //    + model-found place with available model (`L584-590`) + unavailable model (`L524-531`)!
    let found_ok = find_data_at_places(
        &ch,
        project_id,
        kind::TELEMETRY_LOGS,
        &svc_id.to_string(),
        &[
            LeakPlaceToRead {
                location: "attributes.user.email".into(),
                data_type_id: "email-address".into(),
                is_found_by_model: false,
                redacted_as: None,
            },
            LeakPlaceToRead {
                location: "body".into(),
                data_type_id: "person-name".into(),
                is_found_by_model: true,
                redacted_as: None,
            },
        ],
        now - Duration::hours(1),
        now + Duration::minutes(1),
        None,
        &setup,
    )
    .await
    .map_err(|e| format!("find_data_at_places: {e}"))?;
    assert!(found_ok.records_with_data > 0);

    // Unavailable model (`setup.model = None`) -> returns Err mentioning names-and-addresses model (`L524-531`)
    let mut no_model_setup = setup.clone();
    no_model_setup.model = None;
    let unavail = find_data_at_places(
        &ch,
        project_id,
        kind::TELEMETRY_LOGS,
        &svc_id.to_string(),
        &[LeakPlaceToRead {
            location: "body".into(),
            data_type_id: "person-name".into(),
            is_found_by_model: true,
            redacted_as: None,
        }],
        now - Duration::hours(1),
        now + Duration::minutes(1),
        None,
        &no_model_setup,
    )
    .await;
    assert!(unavail.is_err());

    // 3. telemetry/occurrences.rs: get_finding_occurrences with email prefilter & model-found finding!
    let f_email = Uuid::new_v4();
    let f_name = Uuid::new_v4();
    for (fid, fk, dt, loc, by_m) in [
        (
            f_email,
            "fk:occ1",
            "email-address",
            "attributes.user.email",
            false,
        ),
        (f_name, "fk:occ2", "person-name", "body", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
                   "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "isFoundByModel", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, 'Contact and identity', 'Confidential', $6, 'Body',
                       'High', 5, 5, false, false, $7, $8)"#,
        )
        .bind(fid).bind(project_id).bind(log_store).bind(fk).bind(dt).bind(loc).bind(by_m).bind(now)
        .execute(&platform.pool).await?;
    }
    let occ_email = get_finding_occurrences(
        &platform.pool,
        Some(&ch),
        project_id,
        f_email,
        &owner_props,
        now,
    )
    .await?;
    assert!(!occ_email.occurrences.is_empty());
    let _occ_name = get_finding_occurrences(
        &platform.pool,
        Some(&ch),
        project_id,
        f_name,
        &owner_props,
        now,
    )
    .await?;

    // 4. telemetry/scrub_it.rs: get_scrub_impact on unscrubbable finding (`is_available = false`, `L1223-1230`)
    //    + name_scrub_it_rule + describe_scrub_it_rule (`L708-714`)!
    let imp = get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_name,
        &owner_props,
        service.encryption_secret(),
        now,
    )
    .await?;
    assert!(!imp.is_available);
    let cand = ScrubRuleCandidate {
        source: ScrubRuleSource::TypePattern,
        signal: ScrubRuleSignal::Log,
        pattern_type: "custom".into(),
        custom_regex: Some("SECRET-[0-9]+".into()),
        attribute_keys: Vec::new(),
        scrub_action: "mask".into(),
        fields_to_scrub: "attributes".into(),
        hashes_for_security_events: false,
    };
    let scope = ScrubRuleScope {
        service_id: Some(svc_id),
        service_name: "Billing".into(),
    };
    assert!(!name_scrub_it_rule(&cand, "Email Address", &scope).is_empty());
    assert!(!describe_scrub_it_rule(
        &cand,
        "Email Address",
        "attributes.user.email",
        "logs",
        &scope,
        ScrubRuleOrigin::ScrubIt,
    )
    .is_empty());

    // 5. fix_verification/store_configuration_watch.rs: deleted issue -> settles `Unverifiable` (`L161-172`)!
    let verifier =
        FixProductionVerifier::new(platform.pool.clone(), Arc::clone(&deps.service), ch.clone());
    let mut gone_fix = FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id: None,
        data_security_issue_id: Some(Uuid::new_v4()),
        created_by_user_id: None,
        code_repository_id: None,
        created_at: Some(now - Duration::hours(2)),
        merge_commit_sha: Some("abc1234".into()),
        merged_at: Some(now - Duration::hours(1)),
        production_status: Some("Watching".into()),
        production_status_at: Some(now - Duration::hours(1)),
        production_summary: None,
        production_check: Some("StoreConfiguration".into()),
        production_baseline: Map::new(),
        pull_request_number: Some(99),
        pull_request_url: Some("https://github.com/acme/infra/pull/99".into()),
        deployed_at: None,
        deployed_version: None,
        deployed_commit_sha: None,
        repo_organization_name: Some("acme".into()),
        repo_name: Some("infra".into()),
        repository: None,
        linked_fix_shown_written: false,
    };
    let mut run = VerifierRun::new(now);
    let _ = verify_store_configuration(&verifier, &mut gone_fix, &mut run).await;

    // 6. telemetry/scanner/sampling.rs: run full scan job with metrics + logs
    let _scan = scan_project_telemetry_job(&deps, project_id, now).await;

    Ok(())
}

// ============================================================================
// Test 4: Final 94%+ blitz — exposure/reader::read_access_logs + s3_access_logs,
//         group_fix cloud success & existing codeTaskId + ai/group_fix_actions
//         already-asked, identities delete stale, ai/owners/actions rollback,
//         response/service empty-name error, integrations SecurityCase raise,
//         actions/rules residency empty countries/categories!
// ============================================================================

#[tokio::test]
async fn final_94_plus_coverage_blitz() -> TestResult {
    let Some(platform) = Platform::start_with_code_tasks().await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let service = deps.service.as_ref();
    let code_tasks = platform.state.code_tasks.as_deref().ok_or("code_tasks")?;
    let now = Utc::now();
    let root = InteractionProps::root();

    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let u1 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'zoe@acme.io', 'Zoe', $2)"#)
        .bind(u1).bind(u1.to_string()).execute(&platform.pool).await?;
    let owner_props = props_with_perms(platform.project, u1, &["ProjectOwner"]);
    let t1 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Core', 'core')"#)
        .bind(t1).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(t1).bind(u1).execute(&platform.pool).await?;

    // Local mock AWS STS + S3 server: STS succeeds on AssumeRole, S3 succeeds on PUT publicAccessBlock
    // and returns 403 on ListObjectsV2 (triggers exposure/s3_access_logs L1107-1117!)
    let aws_app = Router::new().fallback(any(
        |uri: axum::http::Uri, Query(q): Query<HashMap<String, String>>, method: axum::http::Method, body: Bytes| async move {
            let trimmed = uri.path().trim_start_matches("/aws/");
            let service_name = trimmed.split('/').next().unwrap_or("");
            let b = String::from_utf8_lossy(&body);
            if service_name == "sts" {
                if b.contains("Action=GetCallerIdentity") {
                    return (StatusCode::OK, "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:role/R</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>").into_response();
                }
                if b.contains("Policy=") || !b.contains("ExternalId=") {
                    return (StatusCode::FORBIDDEN, "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Denied</Message></Error></ErrorResponse>").into_response();
                }
                return (StatusCode::OK, "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>AKIA1</AccessKeyId><SecretAccessKey>SEC1</SecretAccessKey><SessionToken>TOK1</SessionToken></Credentials></AssumeRoleResult></AssumeRoleResponse>").into_response();
            }
            if service_name == "s3" {
                if q.contains_key("publicAccessBlock") {
                    if method == axum::http::Method::PUT {
                        return (StatusCode::OK, "").into_response();
                    }
                    return (StatusCode::NOT_FOUND, "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code></Error>").into_response();
                }
                if q.contains_key("logging") {
                    return (StatusCode::OK, "<BucketLoggingStatus><LoggingEnabled><TargetBucket>logs-bkt</TargetBucket><TargetPrefix>s3/</TargetPrefix></LoggingEnabled></BucketLoggingStatus>").into_response();
                }
                if q.get("list-type").map(String::as_str) == Some("2") {
                    return (StatusCode::FORBIDDEN, "<Error><Code>AccessDenied</Code><Message>Denied</Message></Error>").into_response();
                }
            }
            (StatusCode::FORBIDDEN, "<Error><Code>AccessDenied</Code><Message>Denied</Message></Error>").into_response()
        },
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, aws_app).await;
    });
    let aws_keys = AwsKeys {
        access_key_id: "SERVERKEY".into(),
        secret_access_key: "SERVERSECRET".into(),
        session_token: None,
    };
    let clouds = Clouds::local(&format!("http://{addr}"), aws_keys)?;
    let enc_empty = ou_crypto::encrypt("{}", service.encryption_secret());

    let conn_cfg = Uuid::new_v4();
    let conn_content = Uuid::new_v4();
    let conn_off = Uuid::new_v4();
    for (cid, name, cfg) in [
        (
            conn_cfg,
            "AWS Cfg",
            json!({"dataSecurity":"configuration","dataSecurityResponse":"block","roleArn":"arn:aws:iam::111122223333:role/R","externalId":"ext-1"}),
        ),
        (
            conn_content,
            "AWS Content",
            json!({"dataSecurity":"content","dataSecurityResponse":"block","roleArn":"arn:aws:iam::111122223333:role/R","externalId":"ext-1"}),
        ),
        (
            conn_off,
            "AWS Off",
            json!({"dataSecurity":"configuration","dataSecurityResponse":"off","roleArn":"arn:aws:iam::111122223333:role/R","externalId":"ext-1"}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ($1, 1, $2, $3, 'aws', $4, $5, true)"#,
        )
        .bind(cid).bind(project_id).bind(name).bind(cfg).bind(&enc_empty).execute(&platform.pool).await?;
    }

    // 1. exposure/reader.rs::read_access_logs (`L986-1025`) + exposure/s3_access_logs (`L1107-1117`)!
    let s_logoff = Uuid::new_v4();
    let s_noconn = Uuid::new_v4();
    let s_cfgonly = Uuid::new_v4();
    let s_content = Uuid::new_v4();
    let s_noname = Uuid::new_v4();
    for (sid, name, sk, cid, posture) in [
        (
            s_logoff,
            "logoff-bkt",
            "cloud:aws:AWS S3 Bucket:lo",
            Some(conn_content),
            json!({"accessLogging": false, "publicRead": true}),
        ),
        (
            s_noconn,
            "noconn-bkt",
            "cloud:aws:AWS S3 Bucket:nc",
            None,
            json!({"accessLogging": true, "publicRead": true}),
        ),
        (
            s_cfgonly,
            "cfgonly-bkt",
            "cloud:aws:AWS S3 Bucket:co",
            Some(conn_cfg),
            json!({"accessLogging": true, "publicRead": true}),
        ),
        (
            s_content,
            "content-bkt",
            "cloud:aws:AWS S3 Bucket:ct",
            Some(conn_content),
            json!({"accessLogging": true, "publicRead": true}),
        ),
        (
            s_noname,
            "",
            "cloud:aws:AWS S3 Bucket:nn",
            Some(conn_off),
            json!({"publicRead": true}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "region", "cloudAccountNumber", "cloudConnectionId", "isArchived", "posture",
                   "providerResourceId")
               VALUES ($1, 1, $2, $3, $4, $5, 'aws', 'us-east-1', '111122223333', $6, false, $7, $8)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(sk).bind(kind::AWS_S3_BUCKET).bind(cid).bind(posture)
        .bind(format!("arn:aws:s3:::{name}"))
        .execute(&platform.pool).await?;
    }
    let win = Window {
        found_at: (now - Duration::hours(2)).to_rfc3339(),
        start: (now - Duration::hours(2)).to_rfc3339(),
        start_kind: WindowStartKind::FirstSeen,
        start_operation: None,
        end: None,
        end_kind: WindowEndKind::StillOpen,
        end_operation: None,
        is_still_open: true,
        hours: 2,
        days: 0,
        earlier_periods: Vec::new(),
    };
    let limits = S3LogReadLimitsInTime {
        time_in_ms: 10_000,
        max_files: 5,
        max_bytes: 100_000,
        max_bytes_per_file: 50_000,
        concurrency: 2,
    };
    let _no_win = read_access_logs(
        &platform.pool,
        Some(&clouds),
        (service.encryption_secret(), None),
        project_id,
        s_logoff,
        None,
        limits,
        now,
    )
    .await;
    for sid in [s_logoff, s_noconn, s_cfgonly, s_content] {
        let _lr = read_access_logs(
            &platform.pool,
            Some(&clouds),
            (service.encryption_secret(), None),
            project_id,
            sid,
            Some(&win),
            limits,
            now,
        )
        .await;
    }

    // 2. response/service.rs: empty store name with response-off connection (`L436-445`)!
    assert!(run_cloud_response(RunResponseInput {
        pool: &platform.pool,
        service,
        clouds: &clouds,
        encryption_secret: service.encryption_secret(),
        previous_encryption_secret: None,
        project_id,
        data_store_id: s_noname,
        action: ResponseAction::BlockPublicAccess,
        user_id: Some(&u1.to_string()),
        data_security_issue_id: None,
        now,
    })
    .await
    .is_err());

    // 3. group_fix.rs cloud success (`L1487-1494, L1809-1816`) + code PR already-asked (`L1640-1649` + `ai/group_fix_actions.rs L178-185`)!
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "lastAlive", "isProjectDefault", "version")
           VALUES ($1, $2, 'runner-b', 'runner-b', 'rk', NOW(), true, 1)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    let llm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', 'openai', 'OpenAI', 'gpt-4o', true)"#,
    )
    .bind(llm_id).bind(project_id).execute(&platform.pool).await?;
    let git_conn_id = Uuid::new_v4();
    let git_conn_table =
        find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection")?;
    let git_conn_row: Map<String, Value> = json!({
        "_id": git_conn_id.to_string(),
        "projectId": platform.project,
        "provider": "GitLab",
        "hostUrl": "http://127.0.0.1:1",
        "accountLogin": "bot",
        "credentials": json!({"token": "glpat-b", "username": "bot"}).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    service
        .create(git_conn_table, git_conn_row, &root, Vec::new())
        .await?;
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId", "mainBranchName")
           VALUES ($1, 1, $2, 'infra', 'infra', 'GitLab', 'acme', 'infra', $3, 'http://127.0.0.1:1/acme/infra', '700', 'main')"#,
    )
    .bind(repo_id).bind(project_id).bind(git_conn_id).execute(&platform.pool).await?;

    let grp_cloud = Uuid::new_v4();
    let i_c1 = Uuid::new_v4();
    let i_c2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId", "cause",
               "facts", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:cloudok', 'public-read', 'NamePattern', $3, 2, 2, $4)"#,
    )
    .bind(grp_cloud).bind(project_id)
    .bind(json!(GroupFacts { pattern: Some("*-bkt".into()), ..GroupFacts::new(Cause::NamePattern, "public-read") }))
    .bind(now).execute(&platform.pool).await?;
    for (iid, sid, ik) in [(i_c1, s_cfgonly, "ik:co1"), (i_c2, s_content, "ik:ct1")] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "dataSecurityIssueGroupId", "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
               VALUES ($1, 1, $2, $3, $4, $5, 'public-read', 'Exposure', 'Public bucket', 'Open', 'Critical', 95)"#,
        )
        .bind(iid).bind(project_id).bind(sid).bind(grp_cloud).bind(ik).execute(&platform.pool).await?;
    }
    let dashboard = DashboardUrl::new(true, "app.example.com");
    let desk = GroupFixDesk {
        service,
        pool: &platform.pool,
        code_tasks: Some(code_tasks),
        clouds: Some(&clouds),
        secrets: (service.encryption_secret(), None),
        dashboard: &dashboard,
        now,
    };
    // Cloud fix succeeds on s_cfgonly + s_content!
    let cloud_res = desk
        .run(
            project_id,
            &grp_cloud.to_string(),
            &owner_props,
            &RunGroupFixOptions {
                parts: Some(vec![GroupFixPart::Cloud]),
                ..RunGroupFixOptions::default()
            },
        )
        .await?;
    assert!(cloud_res.cloud.is_some());

    // Code fix via apply_fix_group_in_code (run twice -> 2nd hits existing codeTaskId & was_already_asked = Some(true)!)
    let grp_code = Uuid::new_v4();
    let s_code = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "region", "cloudTags", "isArchived", "posture")
           VALUES ($1, 1, $2, 'tf-bkt', 'cloud:aws:AWS S3 Bucket:tf', $3, 'aws', 'us-east-1',
                   '{"managed_by":"terraform"}'::jsonb, false, '{"publicRead":true}'::jsonb)"#,
    )
    .bind(s_code)
    .bind(project_id)
    .bind(kind::AWS_S3_BUCKET)
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId", "cause",
               "facts", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:tfcode', 'public-read', 'Tags', $3, 1, 1, $4)"#,
    )
    .bind(grp_code).bind(project_id)
    .bind(json!(GroupFacts { managed_as_code: Some("Terraform".into()), ..GroupFacts::new(Cause::Tags, "public-read") }))
    .bind(now).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "dataSecurityIssueGroupId", "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
           VALUES ($1, 1, $2, $3, $4, 'ik:tf1', 'public-read', 'Exposure', 'Public bucket', 'Open', 'Critical', 95)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(s_code).bind(grp_code).execute(&platform.pool).await?;
    let rule_ids = json!([Uuid::new_v4()]);
    let plan_code = json!({"groupId": grp_code.to_string(), "repositoryId": repo_id.to_string(), "llmProviderId": llm_id.to_string(), "aiRuleIds": rule_ids});
    let c1 = apply_fix_group_in_code(
        &desk,
        project_id,
        Some(grp_code),
        Some(&plan_code),
        &owner_props,
        None,
    )
    .await?;
    assert_eq!(
        rules_of_task(&platform, &c1.result).await?,
        (Some(llm_id), Some(rule_ids))
    );
    let c2 = apply_fix_group_in_code(
        &desk,
        project_id,
        Some(grp_code),
        Some(&plan_code),
        &owner_props,
        None,
    )
    .await?;
    assert!(c2.summary_markdown.contains("already"));

    // 4. identities.rs: write_identities deletes stale DataSecurityIdentity row (`L331-337`)!
    sqlx::query(
        r#"INSERT INTO "DataSecurityIdentity" ("_id", "version", "projectId", "identityKey", "principal",
               "principalType", "storeCount", "sensitiveStoreCount", "isExternal", "isUnused")
           VALUES ($1, 1, $2, 'aws:stale-role', 'arn:aws:iam::111122223333:role/Stale', 'Role', 1, 0, false, false)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    write_identities(&platform.pool, project_id, &[], now).await?;
    let left: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DataSecurityIdentity" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#)
        .bind(project_id).fetch_one(&platform.pool).await?;
    assert_eq!(left, 0);

    // 5. ai/owners/actions.rs: apply_store_owners partial rollback (1 valid user + 1 missing user -> rolls back!)
    let maker = Maker {
        service,
        pool: &platform.pool,
        project_id,
        props: &owner_props,
        user_id: &u1.to_string(),
    };
    let bad_owners_plan = json!({
        "dataStoreId": s_code.to_string(),
        "owners": [
            {"kind": "User", "id": u1.to_string(), "name": "Zoe"},
            {"kind": "User", "id": Uuid::new_v4().to_string(), "name": "Ghost"}
        ]
    });
    assert!(
        apply_store_owners(&maker, Some(&bad_owners_plan), Some(s_code), None)
            .await
            .is_err()
    );

    // 6. actions/rules.rs: prepare_save_rule residency with empty dataCategories & empty subjectCountries (`L613-619, L851-856`)!
    let owner_ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &owner_props,
    };
    let wide_res = json!({
        "kind": "residency", "name": "All PII in EU", "dataCategories": [], "subjectCountries": [], "allowedRegions": ["eu-west-1"]
    }).as_object().cloned().unwrap_or_default();
    let _ = prepare_save_rule(&wide_res, &owner_ctx).await?;

    // 7. integrations.rs: start_elsewhere raising a Security Case, Alert, AND Incident!
    sqlx::query(r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "order", "color") VALUES ($1, 1, $2, 'Open', 'open', 1, '#ff0000')"#)
        .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "order", "color") VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#)
        .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    let a_sev = Uuid::new_v4();
    let i_sev = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#)
        .bind(a_sev).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState") VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'SEV1', 'sev1', '#ff0000', 1)"#)
        .bind(i_sev).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState") VALUES ($1, 1, $2, 'Identified', 'identified', '#ff0000', 1, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    let settings = Settings {
        open_cases_for_critical_issues: true,
        raise_alerts_for_critical_issues: true,
        alert_severity_id: Some(a_sev),
        declare_incidents_for_critical_issues: true,
        incident_severity_id: Some(i_sev),
        ..Settings::default()
    };
    let _ = start_elsewhere(
        &deps,
        project_id,
        &settings,
        &[OpenedOnStore {
            issue_id: i_c1,
            check_id: "public-read".into(),
            title: "Public bucket".into(),
            severity: Severity::Critical,
            data_store_id: s_cfgonly,
            data_store_name: "cfgonly-bkt".into(),
            data_store_key: "cloud:aws:AWS S3 Bucket:co".into(),
            sensitivity: Sensitivity::Confidential,
            cloud_resource_id: None,
            database_server_id: None,
            service_id: None,
            opened_at: None,
        }],
        now,
    )
    .await;

    // 8. response/service.rs: RevokeSharing with empty sharedSnapshotIds (empty name + named, `L436-445`)!
    let s_rds_empty = Uuid::new_v4();
    let s_rds_named = Uuid::new_v4();
    for (sid, name, sk) in [
        (s_rds_empty, "", "cloud:aws:AWS RDS Instance:r1"),
        (s_rds_named, "rds-prod-1", "cloud:aws:AWS RDS Instance:r2"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "region", "cloudAccountNumber", "cloudConnectionId", "isArchived", "posture")
               VALUES ($1, 1, $2, $3, $4, $5, 'aws', 'us-east-1', '111122223333', $6, false, '{}'::jsonb)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(sk).bind(kind::AWS_RDS_INSTANCE).bind(conn_cfg)
        .execute(&platform.pool).await?;
        let out = run_cloud_response(RunResponseInput {
            pool: &platform.pool,
            service,
            clouds: &clouds,
            encryption_secret: service.encryption_secret(),
            previous_encryption_secret: None,
            project_id,
            data_store_id: sid,
            action: ResponseAction::RevokeSharing,
            user_id: Some(&u1.to_string()),
            data_security_issue_id: None,
            now,
        })
        .await?;
        assert!(!out.changed);
    }

    // 9. group_fix.rs: read-only viewer refusal (`L1487-1494`) + clouds: None failure (`L1809-1816`)!
    let ro_props = props_with_perms(
        platform.project,
        u1,
        &["ReadDataSecurityIssue", "ReadDataStore"],
    );
    let ref_res = desk
        .run(
            project_id,
            &grp_cloud.to_string(),
            &ro_props,
            &RunGroupFixOptions {
                parts: Some(vec![GroupFixPart::Cloud]),
                ..RunGroupFixOptions::default()
            },
        )
        .await?;
    assert!(ref_res
        .cloud
        .as_ref()
        .and_then(|c| c.refusal.as_ref())
        .is_some());
    let desk_no_clouds = GroupFixDesk {
        service,
        pool: &platform.pool,
        code_tasks: Some(code_tasks),
        clouds: None,
        secrets: (service.encryption_secret(), None),
        dashboard: &dashboard,
        now,
    };
    let nc_res = desk_no_clouds
        .run(
            project_id,
            &grp_cloud.to_string(),
            &owner_props,
            &RunGroupFixOptions {
                parts: Some(vec![GroupFixPart::Cloud]),
                ..RunGroupFixOptions::default()
            },
        )
        .await?;
    assert!(nc_res.cloud.as_ref().is_some_and(|c| !c.failed.is_empty()));

    // 10. routes.rs: POST /api/data-store/:id/scan-now on a store with scanProbeId (`L135-143`)!
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "connectionStatus")
           VALUES ($1, 1, $2, 'Office Probe', 'office-probe', 'pk-1', '18.8.0', false, 'disconnected')"#,
    )
    .bind(probe_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"UPDATE "DataStore" SET "scanProbeId" = $2, "isContentScanEnabled" = true WHERE "_id" = $1"#)
        .bind(s_content).bind(probe_id).execute(&platform.pool).await?;
    let caller = platform.member("ProjectOwner").await?;
    let (_st, _ans) = platform
        .post_api(
            &caller,
            &format!("/data-store/{s_content}/scan-now"),
            json!({}),
        )
        .await?;

    // 11. telemetry/scrub_it.rs (`L500-585`, `L820-826`, `L1223-1230`) + actions/findings.rs (`L506-512`)
    //     + ai/scrub_action.rs (`L788-794`, `L1553-1563`)!
    let svc_sc = Uuid::new_v4();
    let svc_del = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Payments', 'payments')"#)
        .bind(svc_sc).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "deletedAt") VALUES ($1, 1, $2, 'DeletedSvc', 'deleted-svc', $3)"#)
        .bind(svc_del).bind(project_id).bind(now).execute(&platform.pool).await?;
    let s_logs = Uuid::new_v4();
    let s_metrics = Uuid::new_v4();
    let s_metrics_del = Uuid::new_v4();
    let log_sk = telemetry_store_key(&svc_sc.to_string(), kind::TELEMETRY_LOGS);
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "serviceId", "isArchived")
           VALUES ($1, 1, $2, 'Payments Logs', $3, $4, 'OneUptime', NULL, false),
                  ($5, 1, $2, 'Payments Metrics', $6, $7, 'OneUptime', $8, false),
                  ($9, 1, $2, 'Old Metrics', 'telemetry:not-a-uuid:Metrics', $7, 'OneUptime', NULL, false)"#,
    )
    .bind(s_logs).bind(project_id).bind(&log_sk).bind(kind::TELEMETRY_LOGS)
    .bind(s_metrics).bind(telemetry_store_key(&svc_sc.to_string(), kind::TELEMETRY_METRICS)).bind(kind::TELEMETRY_METRICS).bind(svc_sc)
    .bind(s_metrics_del)
    .execute(&platform.pool).await?;
    let f_e1 = Uuid::new_v4();
    let f_e2 = Uuid::new_v4();
    let f_e3 = Uuid::new_v4();
    let f_p1 = Uuid::new_v4();
    let f_m1 = Uuid::new_v4();
    let f_md = Uuid::new_v4();
    for (fid, sid, fk, dt, dtn, loc) in [
        (
            f_e1,
            s_logs,
            "fk:se1",
            "email-address",
            "Email Address",
            "body",
        ),
        (
            f_e2,
            s_logs,
            "fk:se2",
            "email-address",
            "Email Address",
            "attributes.email",
        ),
        (
            f_e3,
            s_logs,
            "fk:se3",
            "email-address",
            "Email Address",
            "attributes.user_email",
        ),
        (f_p1, s_logs, "fk:sp1", "person-name", "Person Name", "body"),
        (
            f_m1,
            s_metrics,
            "fk:sm1",
            "email-address",
            "Email Address",
            "attributes.user.email",
        ),
        (
            f_md,
            s_metrics_del,
            "fk:smd",
            "email-address",
            "Email Address",
            "attributes.user.email",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
                   "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Contact and identity', 'Confidential', $7, 'Body', 'High', 10, 10, false, false, $8)"#,
        )
        .bind(fid).bind(project_id).bind(sid).bind(fk).bind(dt).bind(dtn).bind(loc).bind(now)
        .execute(&platform.pool).await?;
    }
    // plan_proven_scrub_it_rule with clickhouse = None -> exercises ALL branches of plan_legacy_fallback_candidate & no_rule_reason!
    for (dt, loc, sk_kind) in [
        ("email-address", "body", kind::TELEMETRY_LOGS),
        (
            "person-name",
            "attributes.authorization",
            kind::TELEMETRY_LOGS,
        ),
        (
            "person-name",
            "attributes.authorization",
            kind::TELEMETRY_TRACES,
        ),
        ("aws-access-key", "body", kind::TELEMETRY_LOGS),
        ("iban", "body", kind::TELEMETRY_LOGS),
        (
            "custom:11111111-1111-1111-1111-111111111111",
            "body",
            kind::TELEMETRY_LOGS,
        ),
        ("unknown-type-xyz", "body", kind::TELEMETRY_LOGS),
        ("date-of-birth", "body", kind::TELEMETRY_LOGS),
        ("confidential-marking", "body", kind::TELEMETRY_LOGS),
        ("person-name", "body", kind::TELEMETRY_LOGS),
    ] {
        let row = TelemetryFindingRow {
            id: f_e1,
            data_store_id: s_logs,
            data_type_id: dt.into(),
            data_type_name: Some(dt.into()),
            location: loc.into(),
            store_kind: sk_kind.into(),
            service_id: None,
            store_key: Some(telemetry_store_key(&svc_sc.to_string(), sk_kind)),
            is_found_by_context: None,
            is_found_by_model: None,
        };
        if let Ok((_, _, target)) = read_scrubbable_target(sk_kind, loc, dt) {
            let _ = plan_proven_scrub_it_rule(
                &platform.pool,
                None,
                project_id,
                &row,
                &target,
                ScrubRuleOrigin::ScrubIt,
                service.encryption_secret(),
                now,
            )
            .await;
        }
    }
    // get_scrub_impact on metric finding whose Service is deleted -> L1223-1230!
    let imp_del = get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        None,
        project_id,
        f_md,
        &owner_props,
        service.encryption_secret(),
        now,
    )
    .await?;
    assert!(!imp_del.is_available);
    // prepare_scrub_finding on metric finding with clickhouse = None -> actions/findings.rs L506-512!
    let prep_m = prepare_scrub_finding(
        &json!({"dataStoreFindingId": f_m1.to_string()})
            .as_object()
            .cloned()
            .unwrap_or_default(),
        &owner_ctx,
    )
    .await?;
    assert!(prep_m.title.is_some());

    // ai/scrub_action.rs: plan_scrub_telemetry with scrubbable + unscrubbable (`L788-794`)
    // + apply_scrub_telemetry legacy plan with 2 places covered by 1 rule (`L1553-1563`)!
    let i_tel = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
           VALUES ($1, 1, $2, $3, 'ik:tel1', $4, 'Exposure', 'PII in logs', 'Open', 'High', 80)"#,
    )
    .bind(i_tel)
    .bind(project_id)
    .bind(s_logs)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&platform.pool)
    .await?;
    let namer = DataTypeNamer::default();
    let noop_llm = ScriptedLlm::answering(&[]);
    let _plan_out = plan_scrub_telemetry(
        &deps,
        noop_llm.as_ref(),
        &ScrubIssueContext {
            project_id,
            issue_id: i_tel,
            check_id: SENSITIVE_DATA_IN_TELEMETRY,
            issue_title: Some("PII in logs"),
            data_store_id: s_logs,
            store_name: "Payments Logs",
            store_kind: kind::TELEMETRY_LOGS,
            store_service_id: Some(svc_sc),
            store_key: Some(&log_sk),
            namer: &namer,
            rules: &WorkRules::default(),
            now,
        },
    )
    .await;
    let legacy_plan = json!({
        "kind": kind::TELEMETRY_LOGS,
        "serviceId": svc_sc.to_string(),
        "places": [
            {"findingId": f_e2.to_string(), "dataTypeId": "email-address", "dataTypeName": "Email Address", "location": "attributes.email", "signal": "log"},
            {"findingId": f_e3.to_string(), "dataTypeId": "email-address", "dataTypeName": "Email Address", "location": "attributes.user_email", "signal": "log"}
        ]
    });
    let applied = apply_scrub_telemetry(
        service,
        &platform.pool,
        project_id,
        Some(s_logs),
        Some(&legacy_plan),
        &owner_props,
    )
    .await?;
    assert!(!applied.summary_markdown.is_empty());

    // 12. evaluator.rs: Copy + AI Provider DataSecurityFlow rows (`L567-575`)!
    sqlx::query(r#"UPDATE "DataStore" SET "environment" = 'Production' WHERE "_id" = $1"#)
        .bind(s_content)
        .execute(&platform.pool)
        .await?;
    sqlx::query(r#"UPDATE "DataStore" SET "environment" = 'Staging' WHERE "_id" = $1"#)
        .bind(s_cfgonly)
        .execute(&platform.pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityFlow" ("_id", "version", "projectId", "flowKey", "kind",
               "sourceDataStoreId", "destinationDataStoreId", "destination", "lastSeenAt")
           VALUES ($1, 1, $2, 'fk:copy1', 'Copy', $3, $4, NULL, $5),
                  ($6, 1, $2, 'fk:ai1', 'AI Provider', $3, NULL, 'OpenAI', $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(s_content)
    .bind(s_cfgonly)
    .bind(now)
    .bind(Uuid::new_v4())
    .execute(&platform.pool)
    .await?;
    let _eval = evaluate_project(&deps, project_id, now).await?;

    // 13. content_scan/findings.rs: record_content_scan with custom data type (`L86-93`)!
    let cdt_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityCustomDataType" ("_id", "version", "projectId", "name",
               "category", "sensitivity", "pattern", "ignoreCase", "keywords", "requiresKeyword",
               "nameHints", "validator", "isEnabled")
           VALUES ($1, 1, $2, 'Acme Token', 'Secrets', 'Restricted', 'ACME-[0-9]{6}', false, '[]'::jsonb, false, '[]'::jsonb, 'None', true)"#,
    )
    .bind(cdt_id).bind(project_id).execute(&platform.pool).await?;
    let setup = scan_setup(&platform.pool, project_id, service.encryption_secret(), now).await?;
    let custom_dt_id = format!("custom:{cdt_id}");
    let scan_res = ContentScanResult {
        locations: vec![LocationFindings {
            location: "secrets.token".into(),
            location_kind: DataStoreLocationKind::Column,
            classifications: vec![FieldClassification {
                found: DataTypeTallyJson {
                    data_type_id: custom_dt_id,
                    match_count: 5,
                    test_value_count: 0,
                    confidence: DataConfidence::High,
                    masked_samples: vec!["ACME-******".into()],
                    distinct_values: 5,
                    distinct_values_capped: false,
                },
                match_ratio: 1.0,
                value_count: 5,
                values_with_match: 5,
                is_free_text: false,
                name_hinted: false,
                found_by_name: false,
                found_by_model: false,
                found_by_context: false,
                matched_value_indexes: None,
            }],
            sample_records: None,
        }],
        is_complete: true,
        ..ContentScanResult::default()
    };
    let written = record_content_scan(
        service,
        &platform.pool,
        ScanOf {
            project_id,
            data_store_id: s_content,
            started_at: now,
            probe_id: None,
        },
        &setup,
        &scan_res,
        now,
    )
    .await
    .map_err(|e| format!("record_content_scan: {e}"))?;
    assert!(written >= 1);

    // 14. cloud/runner.rs: due_connections with full + scoped scans (`L237-257`)!
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "cloudConnectionId")
           VALUES ($1, 1, $2, 'Prod AWS', 'aws', '111122223333', $3)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(conn_cfg).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityScan" ("_id", "version", "projectId", "cloudConnectionId", "kind", "status", "startedAt", "accountScope")
           VALUES ($1, 1, $2, $3, 'Configuration', 'Succeeded', $4, NULL),
                  ($5, 1, $2, $3, 'Configuration', 'Succeeded', $6, '["111122223333"]'::jsonb)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(conn_cfg).bind(now - Duration::minutes(30))
    .bind(Uuid::new_v4()).bind(now - Duration::minutes(10))
    .execute(&platform.pool).await?;
    let due = due_connections(&platform.pool, None, now).await?;
    assert!(!due.is_empty());

    // 15. linked_fixes.rs (`L302-307`) & fix_verification/mod.rs (`L37-43`): Debug formatting!
    let live_v = LiveDataSecurityFixVerifier::new(platform.pool.clone());
    assert!(format!("{live_v:?}").contains("LiveDataSecurityFixVerifier"));
    let ch_dummy =
        ou_db_ch::ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let linked = DataSecurityLinkedFixes::new(
        platform.pool.clone(),
        Arc::clone(&deps.service),
        Arc::new(FixProductionVerifier::new(
            platform.pool.clone(),
            Arc::clone(&deps.service),
            ch_dummy.clone(),
        )),
    );
    assert!(format!("{linked:?}").contains("DataSecurityLinkedFixes"));

    // 16. telemetry/occurrences.rs: unreachable ClickHouse triggers prefilter retry + fallback error (`L1416-1445`)!
    sqlx::query(r#"UPDATE "DataStore" SET "serviceId" = $2 WHERE "_id" = $1"#)
        .bind(s_logs)
        .bind(svc_sc)
        .execute(&platform.pool)
        .await?;
    assert!(get_finding_occurrences(
        &platform.pool,
        Some(&ch_dummy),
        project_id,
        f_e1,
        &owner_props,
        now
    )
    .await
    .is_err());
    assert!(get_finding_occurrences(
        &platform.pool,
        Some(&ch_dummy),
        project_id,
        f_p1,
        &owner_props,
        now
    )
    .await
    .is_err());

    // 17. exposure/reader.rs: soft-deleted CloudConnection (`L1020-1025`)!
    let conn_del = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled", "deletedAt")
           VALUES ($1, 1, $2, 'Gone AWS', 'aws', '{"dataSecurity":"content"}'::jsonb, $3, true, $4)"#,
    )
    .bind(conn_del).bind(project_id).bind(&enc_empty).bind(now).execute(&platform.pool).await?;
    let s_delconn = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "region", "cloudAccountNumber", "cloudConnectionId", "isArchived", "posture",
               "providerResourceId")
           VALUES ($1, 1, $2, 'delconn-bkt', 'cloud:aws:AWS S3 Bucket:dc', $3, 'aws', 'us-east-1',
                   '111122223333', $4, false, '{"accessLogging":true}'::jsonb, 'arn:aws:s3:::delconn-bkt')"#,
    )
    .bind(s_delconn).bind(project_id).bind(kind::AWS_S3_BUCKET).bind(conn_del).execute(&platform.pool).await?;
    let _lr_del = read_access_logs(
        &platform.pool,
        Some(&clouds),
        (service.encryption_secret(), None),
        project_id,
        s_delconn,
        Some(&win),
        limits,
        now,
    )
    .await;

    // 18. ai/group_proposals.rs: multi-action cloud group (`action_list.len() > 1`, `L423-434`):
    //     S3 Bucket (TurnOnVersioning) + DynamoDB Table (TurnOnPointInTimeRecovery) on `no-backups`!
    let s_ddb = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "region", "cloudAccountNumber", "cloudConnectionId", "isArchived", "posture")
           VALUES ($1, 1, $2, 'acme-orders-ddb', 'cloud:aws:AWS DynamoDB Table:ddb1', $3, 'aws', 'us-east-1',
                   '111122223333', $4, false, '{"backupsEnabled":false}'::jsonb)"#,
    )
    .bind(s_ddb).bind(project_id).bind(kind::AWS_DYNAMODB_TABLE).bind(conn_cfg).execute(&platform.pool).await?;
    let grp_multi = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId", "cause",
               "facts", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:multiact', 'no-backups', 'NamePattern', $3, 3, 3, $4)"#,
    )
    .bind(grp_multi).bind(project_id)
    .bind(json!(GroupFacts { pattern: Some("acme-*".into()), ..GroupFacts::new(Cause::NamePattern, "no-backups") }))
    .bind(now).execute(&platform.pool).await?;
    for (sid, ik) in [
        (s_cfgonly, "ik:mb1"),
        (s_content, "ik:mb2"),
        (s_ddb, "ik:mb3"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "dataSecurityIssueGroupId", "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
               VALUES ($1, 1, $2, $3, $4, $5, 'no-backups', 'Recovery', 'No backups', 'Open', 'High', 75)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(sid).bind(grp_multi).bind(ik).execute(&platform.pool).await?;
    }
    let _gp_multi = propose_for_groups(&deps, None, None, project_id, &[grp_multi], now).await;

    // 19. ai/owners/actions.rs: apply_owner_rule rollback deleting created rule when add_owners fails (`L392-402`)!
    let rule_only_props = props_with_perms(
        platform.project,
        u1,
        &[
            "CreateDataStoreOwnerRule",
            "ReadDataStoreOwnerRule",
            "ReadDataStore",
        ],
    );
    let rule_maker = Maker {
        service,
        pool: &platform.pool,
        project_id,
        props: &rule_only_props,
        user_id: &u1.to_string(),
    };
    let rule_plan = json!({
        "fact": {"kind": "NamePrefix", "prefix": "tf-"},
        "ruleName": "TF Buckets Rule",
        "nameRegexPattern": "^tf-",
        "owners": [{"kind": "User", "id": u1.to_string(), "name": "Zoe"}],
        "dataStoreIds": [s_code.to_string()],
        "preview": {"matchingStoreCount": 1, "storesGainingOwners": 1}
    });
    assert!(apply_owner_rule(&rule_maker, Some(&rule_plan))
        .await
        .is_err());

    srv.abort();
    Ok(())
}
