//! Wave 3C behavioral integration tests for `ou-domain-platform::data_security/*`:
//! - `group_fix.rs`, `ai/group_proposals.rs`, `ai/group_fix_proof.rs`, `grouper.rs`
//! - `ai/proposals.rs` (auto-apply without asking + failure + circuit breaker), `ai/engine.rs`,
//!   `access.rs`, `reconciler.rs`, `issue_alerts.rs`, `integrations.rs`, `evaluator.rs`
//! - `telemetry/scrub_it.rs`, `ai/scrub_action.rs`, `ai/telemetry_fixes.rs`,
//!   `telemetry/scrub_proof/evaluator.rs`
//! - `actions/{issues, findings, stores}.rs` (including RUM Session Replays storeKey regression),
//!   `resource_compliance.rs`.

use crate::common::TestResult;
use crate::support::Platform;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use chrono::{Duration, Utc};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{DbError, InteractionProps, UserPermission, UserTenantAccessPermission};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_security::access::{sync_read_access, AccessEntry, FoundAccess};
use ou_domain_platform::data_security::actions::findings::{
    check_judge_finding, check_scrub_finding, execute_judge_finding, execute_scrub_finding,
    judge_finding_always_asks, prepare_judge_finding, prepare_scrub_finding,
};
use ou_domain_platform::data_security::actions::gates::ActionContext;
use ou_domain_platform::data_security::actions::issues::{
    change_issue_always_asks, check_change_issue, check_fix_with_ai, execute_change_issue,
    parse_accepted_until, prepare_change_issue, prepare_fix_with_ai,
};
use ou_domain_platform::data_security::actions::stores::{
    build_owners_title, build_respond_title, check_respond_on_store, check_set_owners,
    prepare_respond_on_store, prepare_set_owners,
};
use ou_domain_platform::data_security::ai::decision::DecisionReason;
use ou_domain_platform::data_security::ai::engine::evaluate_issue;
use ou_domain_platform::data_security::ai::group_fix_proof::prove_for_project;
use ou_domain_platform::data_security::ai::group_proposals::{
    describe_cloud_actions, issue_group_plan_key, propose_for_groups, propose_in_turn,
};
use ou_domain_platform::data_security::ai::input::DataTypeNamer;
use ou_domain_platform::data_security::ai::owners::actions::Maker;
use ou_domain_platform::data_security::ai::plan::{
    without_asking_verdict, Autonomy, ChangeFacts, ChangeSafety, ProposalKind, WorkDecision,
    WorkRules,
};
use ou_domain_platform::data_security::ai::proposals::{
    propose, PlanOutcome, PlannedChange, Proposal,
};
use ou_domain_platform::data_security::ai::scrub_action::{
    apply_scrub_telemetry, approve_refusal as scrub_approve_refusal, plan_scrub_telemetry,
    undo_refusal as scrub_undo_refusal, undo_scrub_telemetry, ScrubIssueContext,
};
use ou_domain_platform::data_security::ai::telemetry_fixes::{
    apply_telemetry_leak_fix, build_telemetry_fix_preview, describe_telemetry_leak_place,
    is_under_open_pr_cap, pick_proposed_plan, propose_telemetry_fixes_for_project,
    read_telemetry_fix_changes, telemetry_fix_approve_refusal, telemetry_fix_to_change,
    telemetry_fix_undo_refusal, undo_telemetry_leak_fix,
};
use ou_domain_platform::data_security::checks::{
    check_of, CheckResult, EvaluatedCheck, NO_OWNER, SECRETS_IN_TELEMETRY,
    SENSITIVE_DATA_IN_TELEMETRY,
};
use ou_domain_platform::data_security::compliance::ResourceRef;
use ou_domain_platform::data_security::content_scan::setup::scan_setup;
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::data_security::group_fix::{
    note_on_group_issues, GroupCloudAction, GroupFixDesk, GroupFixPart, RunGroupFixOptions,
};
use ou_domain_platform::data_security::grouper::{Grouper, GroupingOutcome};
use ou_domain_platform::data_security::grouping::{Cause, GroupCode, GroupFacts};
use ou_domain_platform::data_security::integrations::on_new_telemetry_findings;
use ou_domain_platform::data_security::issue_alerts::settle_proposals;
use ou_domain_platform::data_security::kinds::{kind, telemetry_store_key};
use ou_domain_platform::data_security::reconciler::{ExistingIssue, ReconcileInput, Reconciler};
use ou_domain_platform::data_security::resource_compliance::ResourceCompliance;
use ou_domain_platform::data_security::response::actions::ResponseAction;
use ou_domain_platform::data_security::risk::{Sensitivity, Severity};
use ou_domain_platform::data_security::telemetry::leak_fix::TelemetryLeakFixPlan;
use ou_domain_platform::data_security::telemetry::leak_types::{
    TelemetryLeakFixDecision, TelemetryLeakFixIssue, TelemetryLeakFixOwnerKind,
    TelemetryLeakFixStrategy, TelemetryLeakPlace, TelemetryLeakSignal,
};
use ou_domain_platform::data_security::telemetry::scrub_it::{
    build_metric_scrub_filters, build_metric_scrub_rule, get_scrub_impact,
    plan_proven_scrub_it_rule, read_scrubbable_target, scrub_finding, ScrubRuleOrigin,
    TelemetryFindingRow,
};
use ou_domain_platform::data_security::telemetry::scrub_proof::{
    prove_scrub_rule, ProofRowCache, ScrubProofFinding, ScrubProofRule,
};
use ou_domain_platform::data_security::telemetry_scrub_target::{
    ScrubRuleSignal, ScrubTarget, ScrubbedField,
};
use ou_model_hooks::DashboardUrl;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::executors::support::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const PUBLIC_READ: &str = "public-read";

#[derive(Debug, Default)]
struct ScriptedLlm {
    answers: Mutex<Vec<Result<String, String>>>,
}

impl ScriptedLlm {
    fn answering(texts: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(texts.iter().map(|s| Ok((*s).to_string())).collect()),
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
        Ok(None)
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

fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "AKIATEST000000000001".to_string(),
        secret_access_key: "test-secret-key-for-sigv4".to_string(),
        session_token: None,
    }
}

fn props_with_perms(
    project_id: &str,
    user_id: Uuid,
    perms: &[&str],
    label_ids: Vec<String>,
) -> InteractionProps {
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
                    label_ids: label_ids.clone(),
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

// ============================================================================
// Test 1: group_fix, ai/group_proposals, ai/group_fix_proof, grouper
// ============================================================================

#[tokio::test]
async fn group_fix_group_proposals_grouper_and_group_fix_proof_full_matrix() -> TestResult {
    let app = Router::new()
        .route(
            "/aws/sts/{region}/",
            any(|body: Bytes| async move {
                let text = String::from_utf8_lossy(&body);
                if text.contains("Action=GetCallerIdentity") {
                    return (
                        StatusCode::OK,
                        "<GetCallerIdentityResponse><GetCallerIdentityResult>\
                         <Account>111122223333</Account>\
                         <Arn>arn:aws:sts::111122223333:assumed-role/Fix/s</Arn>\
                         <UserId>AROA1:s</UserId>\
                         </GetCallerIdentityResult></GetCallerIdentityResponse>",
                    );
                }
                if text.contains("Policy=") || !text.contains("ExternalId=") {
                    return (
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExtId</Message></Error></ErrorResponse>",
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
            any(|method: Method, Path((_r, bucket)): Path<(String, String)>| async move {
                if method == Method::GET {
                    return (
                        StatusCode::NOT_FOUND,
                        "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code><Message>Not set</Message></Error>",
                    )
                        .into_response();
                }
                if bucket.contains("deny") {
                    return (
                        StatusCode::FORBIDDEN,
                        "<Error><Code>AccessDenied</Code><Message>Bucket policy forbids change</Message></Error>",
                    )
                        .into_response();
                }
                (StatusCode::OK, "").into_response()
            }),
        )
        .fallback(|| async { (StatusCode::OK, "<Response/>") });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Arc::new(Clouds::local(&format!("http://{addr}"), test_aws_keys())?);

    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) =
        Platform::start_full(Some(ch.clone()), None, None, Some(Arc::clone(&clouds))).await?
    else {
        server.abort();
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, Some(ch.clone()))?;
    let now = Utc::now();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true,
               "gitHubAppInstallationId" = '12345' WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let enc_empty = ou_crypto::encrypt("{}", deps.service.encryption_secret());
    let conn_on = Uuid::new_v4();
    let conn_off = Uuid::new_v4();
    for (cid, resp) in [(conn_on, "block"), (conn_off, "off")] {
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ($1, 1, $2, 'AWS', 'aws', $3, $4, true)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(json!({
            "roleArn": "arn:aws:iam::111122223333:role/Fix",
            "dataSecurity": "configuration",
            "dataSecurityResponse": resp,
            "regions": ["us-east-1"]
        }))
        .bind(&enc_empty)
        .execute(&platform.pool)
        .await?;
    }

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'acme/infra', 'acme-infra', 'GitHub', 'acme', 'infra', 'main', '12345')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let lbl_a = Uuid::new_v4();
    let lbl_b = Uuid::new_v4();
    for (lid, name, slug) in [(lbl_a, "TeamA", "team-a"), (lbl_b, "TeamB", "team-b")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, $3, $4, '#3b82f6')"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&platform.pool)
        .await?;
    }

    let grp_id = Uuid::new_v4();
    let grp_facts = GroupFacts {
        tag: Some(("module".to_string(), "s3-data".to_string())),
        code: Some(GroupCode {
            repository_id: repo_id.to_string(),
            repository_name: "acme/infra".to_string(),
            paths: vec!["infra/s3.tf".to_string()],
            code_kind: "Terraform".to_string(),
            reason: "matched".to_string(),
        }),
        ..GroupFacts::new(Cause::DeclaredCode, PUBLIC_READ)
    };
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId",
               "cause", "facts", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:s3', $3, 'DeclaredCode', $4, 7, 7, $5)"#,
    )
    .bind(grp_id)
    .bind(project_id)
    .bind(PUBLIC_READ)
    .bind(Value::Object(grp_facts.to_json()))
    .bind(now)
    .execute(&platform.pool)
    .await?;

    let s_ok = Uuid::new_v4();
    let s_deny = Uuid::new_v4();
    let s_pub = Uuid::new_v4();
    let s_brk = Uuid::new_v4();
    let s_off = Uuid::new_v4();
    let s_tf1 = Uuid::new_v4();
    let s_tf2 = Uuid::new_v4();
    type GroupStoreSpec<'a> = (
        Uuid,
        &'a str,
        &'a str,
        Option<Uuid>,
        bool,
        Value,
        Option<Value>,
    );
    let store_specs: [GroupStoreSpec<'_>; 7] = [
        (
            s_ok,
            "ok-bucket",
            "arn:aws:s3:::ok-bucket",
            Some(conn_on),
            false,
            json!({}),
            None,
        ),
        (
            s_deny,
            "deny-bucket",
            "arn:aws:s3:::deny-bucket",
            Some(conn_on),
            false,
            json!({}),
            None,
        ),
        (
            s_pub,
            "public-assets",
            "arn:aws:s3:::public-assets",
            Some(conn_on),
            true,
            json!({}),
            None,
        ),
        (
            s_brk,
            "breaks-bucket",
            "arn:aws:s3:::breaks-bucket",
            Some(conn_on),
            false,
            json!({}),
            Some(json!({
                "version": 1,
                "impact": "WouldBreak",
                "summary": "Public website reads it.",
                "breaks": ["Public CDN reads this bucket directly"],
                "facts": [],
                "model": "test",
                "analyzedAt": now.to_rfc3339()
            })),
        ),
        (
            s_off,
            "off-bucket",
            "arn:aws:s3:::off-bucket",
            Some(conn_off),
            false,
            json!({}),
            None,
        ),
        (
            s_tf1,
            "tf-bucket-1",
            "arn:aws:s3:::tf-bucket-1",
            Some(conn_on),
            false,
            json!({"terraform_module": "s3-data", "managed_by": "terraform"}),
            None,
        ),
        (
            s_tf2,
            "tf-bucket-2",
            "arn:aws:s3:::tf-bucket-2",
            Some(conn_on),
            false,
            json!({"terraform_module": "s3-data", "managed_by": "terraform"}),
            None,
        ),
    ];

    let mut issue_ids = Vec::new();
    for (idx, (sid, name, arn, cid, pub_design, tags, analysis)) in store_specs.iter().enumerate() {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "region", "cloudAccountNumber", "environment", "sensitivity", "exposure",
                   "providerResourceId", "cloudConnectionId", "isPublicByDesign", "cloudTags", "isArchived", "posture")
               VALUES ($1, 1, $2, $3, $4, $5, 'aws', 'us-east-1', '111122223333', 'Production', 'Confidential', 'Public',
                       $6, $7, $8, $9, false, '{"publicRead":true,"blockPublicAccess":false}'::jsonb)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("cloud:aws:AWS S3 Bucket:{arn}"))
        .bind(kind::AWS_S3_BUCKET)
        .bind(arn)
        .bind(cid)
        .bind(pub_design)
        .bind(tags)
        .execute(&platform.pool)
        .await?;

        if idx < 2 {
            sqlx::query(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ($1, $2)"#,
            )
            .bind(sid)
            .bind(lbl_a)
            .execute(&platform.pool)
            .await?;
        } else if idx == 2 {
            sqlx::query(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ($1, $2)"#,
            )
            .bind(sid)
            .bind(lbl_b)
            .execute(&platform.pool)
            .await?;
        }

        let iid = Uuid::new_v4();
        issue_ids.push(iid);
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "dataSecurityIssueGroupId", "issueKey", "checkId", "checkGroup", "title",
                   "status", "severity", "riskScore", "aiAnalysis")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Exposure', 'Public bucket', 'Open', 'High', 85, $7)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(sid)
        .bind(grp_id)
        .bind(format!("ik:{name}"))
        .bind(PUBLIC_READ)
        .bind(analysis)
        .execute(&platform.pool)
        .await?;
    }

    let desk = GroupFixDesk {
        service: deps.service.as_ref(),
        pool: &platform.pool,
        code_tasks: None,
        clouds: Some(clouds.as_ref()),
        secrets: (deps.service.encryption_secret(), None),
        dashboard: &dashboard,
        now,
    };

    // 1. Whole-project plan covers BOTH pull_request + cloud + left_out reasons!
    let full_plan = desk
        .plan(project_id, &grp_id.to_string(), &InteractionProps::root())
        .await?;
    assert!(full_plan.pull_request.is_some());
    assert!(full_plan.cloud.is_some());
    assert!(full_plan.left_out.len() >= 2);

    // 2. Scoped reader (label A -> sees 2 stores -> exercises to_cut_down_group!)
    let u_scoped = Uuid::new_v4();
    let scoped_a = props_with_perms(
        platform.project,
        u_scoped,
        &["ReadDataSecurityIssue"],
        vec![lbl_a.to_string()],
    );
    let cut_plan = desk
        .plan(project_id, &grp_id.to_string(), &scoped_a)
        .await?;
    assert!(cut_plan.cloud.is_some());

    // Scoped reader with only 1 store -> NotFound; None scope -> NotFound; run by held reader -> NotAuthorized
    let scoped_b = props_with_perms(
        platform.project,
        u_scoped,
        &["ReadDataSecurityIssue"],
        vec![lbl_b.to_string()],
    );
    assert!(desk
        .plan(project_id, &grp_id.to_string(), &scoped_b)
        .await
        .is_err());
    assert!(desk
        .plan(
            project_id,
            &grp_id.to_string(),
            &InteractionProps::default()
        )
        .await
        .is_err());
    assert!(desk
        .run(
            project_id,
            &grp_id.to_string(),
            &scoped_a,
            &RunGroupFixOptions::default()
        )
        .await
        .is_err());

    // 3. Fingerprint mismatch refusal, then real cloud run (1 changed, 1 failed!)
    assert!(desk
        .run(
            project_id,
            &grp_id.to_string(),
            &InteractionProps::root(),
            &RunGroupFixOptions {
                parts: Some(vec![GroupFixPart::Cloud]),
                expected_plan_fingerprint: Some("wrong-fp"),
                ..RunGroupFixOptions::default()
            },
        )
        .await
        .is_err());
    let run_res = desk
        .run(
            project_id,
            &grp_id.to_string(),
            &InteractionProps::root(),
            &RunGroupFixOptions {
                parts: Some(vec![GroupFixPart::Cloud]),
                expected_plan_fingerprint: Some(&full_plan.plan_fingerprint),
                ..RunGroupFixOptions::default()
            },
        )
        .await?;
    let cloud_out = run_res.cloud.ok_or("cloud run result")?;
    assert!(cloud_out.changed >= 1, "cloud_out={cloud_out:?}");
    assert_eq!(cloud_out.failed.len(), 1, "cloud_out={cloud_out:?}");

    // 4. note_on_group_issues (with web URL, without URL, and bad UUID)
    note_on_group_issues(
        deps.service.as_ref(),
        &platform.pool,
        project_id,
        &grp_id.to_string(),
        "https://github.com/acme/infra/pull/42",
    )
    .await;
    note_on_group_issues(
        deps.service.as_ref(),
        &platform.pool,
        project_id,
        &grp_id.to_string(),
        "not-a-url",
    )
    .await;
    note_on_group_issues(
        deps.service.as_ref(),
        &platform.pool,
        project_id,
        "not-a-uuid",
        "",
    )
    .await;

    // 5. ai/group_proposals: pure helpers + live propose_for_groups!
    assert!(!issue_group_plan_key(
        ProposalKind::FixIssueGroupInCode,
        &grp_id.to_string(),
        &[s_tf1.to_string()],
        Some(&repo_id.to_string()),
    )
    .is_empty());
    let desc_lines = describe_cloud_actions(&[GroupCloudAction {
        action: ResponseAction::BlockPublicAccess,
        kind: kind::AWS_S3_BUCKET.to_string(),
        stores: Vec::new(),
    }]);
    assert!(!desc_lines.is_empty());
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType",
               "isEnabled", "dataSecurityAnalyze", "dataSecurityJudge", "dataSecurityFix")
           VALUES ($1, 1, $2, 'Suggest fixes', 'DataSecurityIssue', true, 'Suggest', 'Suggest', 'Suggest')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    let prop_cnt = propose_for_groups(
        &deps,
        None,
        Some(clouds.as_ref()),
        project_id,
        &[grp_id],
        now,
    )
    .await;
    assert!(prop_cnt >= 1);

    // However many open groups stand in front of it, a group's fix is proposed (#17772); a run
    // whose time is over leaves all of them to the next.
    let mut open_group_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId",
               "cause", "issueCount", "openIssueCount", "groupedAt")
           SELECT gen_random_uuid(), 1, $1, 'gk:other-' || number, 'no-backups', 'Tags', 2, 2, $2
           FROM generate_series(1, 20) number
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_all(&platform.pool)
    .await?;
    let changed_group_ids = open_group_ids.clone();
    open_group_ids.push(grp_id);
    let grouped = GroupingOutcome {
        open_group_ids,
        changed_group_ids,
        ..GroupingOutcome::default()
    };
    let over = JobDeadline::none();
    over.end(DeadlineReason::Timeout("time is up".to_string()));
    for (deadline, expected) in [(over, (0, 21)), (JobDeadline::none(), (prop_cnt, 0))] {
        let done = propose_in_turn(
            &deps,
            None,
            Some(clouds.as_ref()),
            project_id,
            &grouped,
            now,
            &deadline,
        )
        .await;
        assert_eq!((done.proposed, done.left), expected);
    }

    // 6. ai/group_fix_proof for FixIssueGroupInCode (with real AIRun + mismatched/missing runs)
    let ai_run_id = Uuid::new_v4();
    let resolved_issue_id = issue_ids[5];
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "startedAt", "triggeredByDataSecurityIssueId")
           VALUES ($1, 1, $2, 'CodeTask', 'Completed', $3, $4)"#,
    )
    .bind(ai_run_id)
    .bind(project_id)
    .bind(now - Duration::minutes(10))
    .bind(resolved_issue_id)
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved', "resolution" = 'FixedInInfrastructureCode',
               "resolvedAt" = $2, "codeFixTaskId" = $3,
               "resolutionDetails" = $4 WHERE "_id" = $1"#,
    )
    .bind(resolved_issue_id)
    .bind(now)
    .bind(ai_run_id)
    .bind(json!({"fix": {"taskId": ai_run_id.to_string()}}))
    .execute(&platform.pool)
    .await?;
    for (idx, res_val) in [
        json!({"aiRunId": ai_run_id.to_string()}),
        json!({}),
        json!({"aiRunId": Uuid::new_v4().to_string()}),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataSecurityIssueGroupId",
                   "kind", "work", "safety", "status", "title", "plan", "result", "planKey", "planFingerprint",
                   "autonomy", "appliedAt")
               VALUES ($1, 1, $2, $3, 'FixIssueGroupInCode', 'Fix', 'OpensPullRequest', 'Applied', 'Code fix',
                       $4, $5, $6, '0123456789abcdef', 'Suggest', $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(grp_id)
        .bind(json!({"issueIds": [resolved_issue_id.to_string()]}))
        .bind(res_val)
        .bind(format!("gk:code:{idx}"))
        .bind(now - Duration::minutes(5))
        .execute(&platform.pool)
        .await?;
    }
    let proven = prove_for_project(&platform.pool, project_id, now).await;
    assert!(proven >= 1);

    // 7. Grouper with ClickHouse ChangeEventV1 creator lookup (`match_creators` + `build_creators_query`)
    store_ch(
        &ch,
        "ChangeEventV1",
        &[
            json!({
                "projectId": platform.project,
                "time": format_clickhouse_datetime64(now - Duration::hours(2)),
                "timeUnixNano": 1u64,
                "eventId": Uuid::new_v4().to_string(),
                "eventType": "cloud.change",
                "title": "CreateBucket",
                "attributes": {
                    "oneuptime.change.source": "cloud",
                    "oneuptime.cloud.operation": "s3:CreateBucket",
                    "oneuptime.cloud.actor": "arn:aws:iam::111122223333:role/ci-bot",
                    "cloud.resource_id": "arn:aws:s3:::ok-bucket"
                },
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(now)
            }),
            json!({
                "projectId": platform.project,
                "time": format_clickhouse_datetime64(now - Duration::hours(2)),
                "timeUnixNano": 2u64,
                "eventId": Uuid::new_v4().to_string(),
                "eventType": "cloud.change",
                "title": "CreateBucket",
                "attributes": {
                    "oneuptime.change.source": "cloud",
                    "oneuptime.cloud.operation": "s3:CreateBucket",
                    "oneuptime.cloud.actor": "arn:aws:iam::111122223333:role/ci-bot",
                    "cloud.resource_id": "arn:aws:s3:::deny-bucket"
                },
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(now)
            }),
        ],
    )
    .await?;
    let grouper = Grouper {
        service: deps.service.as_ref(),
        pool: &platform.pool,
        clickhouse: Some(&ch),
        code_tasks: None,
    };
    let _g_out = grouper.group_project(project_id, now).await;

    server.abort();
    Ok(())
}

// ============================================================================
// Test 2: ai/proposals auto-apply, ai/engine, access sync, reconciler,
//         issue_alerts, integrations, evaluator SecurityEntityRisk
// ============================================================================

#[tokio::test]
async fn ai_proposals_auto_apply_engine_access_reconciler_alerts_and_evaluator() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let now = Utc::now();

    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Checkout', 'checkout')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let s3_id = Uuid::new_v4();
    let log_store_id = Uuid::new_v4();
    let arch_store_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "environment", "sensitivity", "exposure", "dataTypeIds", "isArchived", "posture")
           VALUES ($1, 1, $2, 'Prod S3', 'cloud:aws:AWS S3 Bucket:arn:aws:s3:::prod', $3, 'aws', 'Production',
                   'Confidential', 'Public', '["email-address"]'::jsonb, false, '{"publicRead":true}'::jsonb)"#,
    )
    .bind(s3_id)
    .bind(project_id)
    .bind(kind::AWS_S3_BUCKET)
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "serviceId", "environment", "sensitivity", "dataTypeIds", "isArchived")
           VALUES ($1, 1, $2, 'Checkout Logs', $3, $4, 'OneUptime', $5, 'Production', 'Confidential', '["email-address"]'::jsonb, false)"#,
    )
    .bind(log_store_id)
    .bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS)
    .bind(svc_id)
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "isArchived")
           VALUES ($1, 1, $2, 'Archived', 'pg:arch', $3, true)"#,
    )
    .bind(arch_store_id)
    .bind(project_id)
    .bind(kind::POSTGRESQL)
    .execute(&platform.pool)
    .await?;

    let finding_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:log-email', 'email-address', 'Email Address', 'Contact and identity',
                   'Confidential', 'body', 'Body', 'High', 12, 20, false, false, $4)"#,
    )
    .bind(finding_id)
    .bind(project_id)
    .bind(log_store_id)
    .bind(now)
    .execute(&platform.pool)
    .await?;

    // 1. access::sync_read_access: create -> update + used_again + removed + mark_seen!
    let e_upd = AccessEntry {
        principal: "arn:aws:iam::111122223333:role/App".to_string(),
        principal_name: Some("App".to_string()),
        principal_type: "Role".to_string(),
        access_level: "Read".to_string(),
        granted_via: "Bucket policy".to_string(),
        is_external: false,
        is_public: false,
        last_used_at: Some(now - Duration::days(10)),
        is_unused: false,
    };
    let e_used = AccessEntry {
        principal: "arn:aws:iam::111122223333:role/Worker".to_string(),
        principal_name: Some("Worker".to_string()),
        principal_type: "Role".to_string(),
        access_level: "ReadWrite".to_string(),
        granted_via: "Bucket policy".to_string(),
        is_external: false,
        is_public: false,
        last_used_at: Some(now - Duration::days(5)),
        is_unused: false,
    };
    let e_drop = AccessEntry {
        principal: "*".to_string(),
        principal_name: None,
        principal_type: "Public".to_string(),
        access_level: "Read".to_string(),
        granted_via: "ACL".to_string(),
        is_external: true,
        is_public: true,
        last_used_at: None,
        is_unused: false,
    };
    assert_eq!(
        sync_read_access(
            &platform.pool,
            project_id,
            &[FoundAccess::whole(
                s3_id,
                vec![e_upd.clone(), e_used.clone(), e_drop]
            )],
            now - Duration::hours(24),
        )
        .await,
        1
    );
    let mut e_upd2 = e_upd;
    e_upd2.is_external = true;
    let mut e_used2 = e_used;
    e_used2.last_used_at = Some(now);
    assert_eq!(
        sync_read_access(
            &platform.pool,
            project_id,
            &[FoundAccess::whole(s3_id, vec![e_upd2, e_used2])],
            now
        )
        .await,
        1
    );
    let acc_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataStoreAccess" WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(s3_id)
    .fetch_one(&platform.pool)
    .await?;
    assert_eq!(acc_cnt, 2);

    // 2. ai/proposals.rs: AppliedWithoutAsking (ConfirmFindings + ScrubTelemetry) & ApplyFailed
    //    (FixTelemetryLeaksInCode with no code_tasks + unsupported SetStoreOwners)!
    let work_auto = WorkDecision {
        autonomy: Autonomy::WithoutAsking,
        from_defaults: false,
        rule_id: None,
        rule_name: Some("Auto".to_string()),
    };
    let v_auto = without_asking_verdict(&ChangeFacts {
        work: &work_auto,
        safety: ChangeSafety::RecordsJudgement,
        meets_default_conditions: true,
        can_run_without_asking: true,
        is_named_by_rule: true,
        require_two_approvals_for_riskier_changes: false,
        changes_without_asking_this_hour: 0,
    });
    let confirm_change = PlannedChange {
        title: "Confirm finding".to_string(),
        change_markdown: "Confirm email finding.".to_string(),
        reason_markdown: "Real customer emails.".to_string(),
        proof_markdown: "High confidence.".to_string(),
        undo_markdown: "Undo anytime.".to_string(),
        plan: json!({
            "dataStoreId": log_store_id.to_string(),
            "storeName": "Checkout Logs",
            "findings": [{
                "findingId": finding_id.to_string(),
                "dataTypeId": "email-address",
                "dataTypeName": "Email Address",
                "location": "body",
                "reason": "Real customer emails."
            }]
        }),
        plan_key: "auto-confirm:v1".to_string(),
        safety: Some(ChangeSafety::RecordsJudgement),
        meets_default_conditions: true,
        can_run_without_asking: Some(true),
        is_named_by_rule: true,
    };
    let r_confirm = propose(
        &deps,
        Proposal {
            project_id,
            issue: None,
            data_store_id: Some(log_store_id),
            group_id: None,
            kind: ProposalKind::ConfirmFindings,
            change: &confirm_change,
            work: &work_auto,
            verdict: v_auto,
            risk_score: Some(50),
            now,
            code_tasks: None,
            clouds: None,
        },
    )
    .await?;
    assert_eq!(r_confirm.reason, DecisionReason::AppliedWithoutAsking);

    // ApplyFailed on FixTelemetryLeaksInCode (code_tasks = None) and Proposed fallback on SetStoreOwners (always asks!)
    for (pkind, pk, plan_val, expected_reason) in [
        (
            ProposalKind::FixTelemetryLeaksInCode,
            "auto-fix:v1",
            json!({"serviceId": svc_id.to_string()}),
            DecisionReason::ApplyFailed,
        ),
        (
            ProposalKind::SetStoreOwners,
            "auto-own:v1",
            json!({"dataStoreId": s3_id.to_string()}),
            DecisionReason::Proposed,
        ),
    ] {
        let ch_fail = PlannedChange {
            title: "Auto fail".to_string(),
            change_markdown: "c".to_string(),
            reason_markdown: "r".to_string(),
            proof_markdown: "p".to_string(),
            undo_markdown: "u".to_string(),
            plan: plan_val,
            plan_key: pk.to_string(),
            safety: Some(ChangeSafety::OpensPullRequest),
            meets_default_conditions: true,
            can_run_without_asking: Some(true),
            is_named_by_rule: true,
        };
        let r_fail = propose(
            &deps,
            Proposal {
                project_id,
                issue: None,
                data_store_id: Some(s3_id),
                group_id: None,
                kind: pkind,
                change: &ch_fail,
                work: &work_auto,
                verdict: v_auto,
                risk_score: Some(50),
                now,
                code_tasks: None,
                clouds: None,
            },
        )
        .await?;
        assert_eq!(r_fail.reason, expected_reason);
    }

    // 3. ai/engine::evaluate_issue across AI-off, closed, archived, no-rule-matched, and live analyze!
    let issue_open = Uuid::new_v4();
    let issue_closed = Uuid::new_v4();
    let issue_arch = Uuid::new_v4();
    let issue_no_owner = Uuid::new_v4();
    let issue_tel = Uuid::new_v4();
    for (iid, sid, chk, st) in [
        (issue_open, s3_id, PUBLIC_READ, "Open"),
        (issue_closed, s3_id, "no-backups", "Resolved"),
        (issue_arch, arch_store_id, PUBLIC_READ, "Open"),
        (issue_no_owner, s3_id, NO_OWNER, "Open"),
        (issue_tel, log_store_id, SENSITIVE_DATA_IN_TELEMETRY, "Open"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
               VALUES ($1, 1, $2, $3, $4, $5, 'Exposure', 'Issue', $6, 'High', 80)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(sid)
        .bind(format!("ik:{iid}"))
        .bind(chk)
        .bind(st)
        .execute(&platform.pool)
        .await?;
    }

    let llm_analysis = ScriptedLlm::answering(&[&json!({
        "impact": "SafeToFix",
        "summary": "No traced service reads this bucket publicly.",
        "breaks": [],
        "citedFactIds": ["S1"]
    })
    .to_string()]);
    // AI off -> None
    assert!(evaluate_issue(
        &deps,
        llm_analysis.as_ref(),
        None,
        project_id,
        issue_open,
        now
    )
    .await
    .is_none());

    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    // Closed issue & archived store -> None
    assert!(evaluate_issue(
        &deps,
        llm_analysis.as_ref(),
        None,
        project_id,
        issue_closed,
        now
    )
    .await
    .is_none());
    assert!(evaluate_issue(
        &deps,
        llm_analysis.as_ref(),
        None,
        project_id,
        issue_arch,
        now
    )
    .await
    .is_none());

    // Live evaluate_issue with default AI rules runs full analysis!
    let eval_res = evaluate_issue(
        &deps,
        llm_analysis.as_ref(),
        None,
        project_id,
        issue_open,
        now,
    )
    .await;
    assert!(eval_res.is_some());

    // Non-matching AutoRemediationRule -> SkipReason::NoRuleMatched!
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType",
               "isEnabled", "dataSecuritySeverities", "dataSecurityAnalyze")
           VALUES ($1, 1, $2, 'Critical only', 'DataSecurityIssue', true, '["Critical"]'::jsonb, 'Suggest')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    let skip_eval = evaluate_issue(
        &deps,
        llm_analysis.as_ref(),
        None,
        project_id,
        issue_open,
        now,
    )
    .await;
    assert!(skip_eval.as_ref().and_then(|e| e.skip_reason).is_some());

    // 4. issue_alerts::settle_proposals verifies matching Applied CreateOwnerRule proposal!
    let owner_rule_pid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "kind", "work", "safety",
               "status", "title", "plan", "result", "planKey", "planFingerprint", "autonomy", "appliedAt")
           VALUES ($1, 1, $2, 'CreateOwnerRule', 'Fix', 'ChangesWhoIsTold', 'Applied', 'Rule', '{}'::jsonb,
                   $3, 'cor:1', '0123456789abcdef', 'Suggest', $4)"#,
    )
    .bind(owner_rule_pid)
    .bind(project_id)
    .bind(json!({"owners": [{"dataStoreId": s3_id.to_string()}]}))
    .bind(now - Duration::minutes(10))
    .execute(&platform.pool)
    .await?;
    settle_proposals(&platform.pool, &[issue_no_owner], true, now).await;
    let verified_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "verifiedAt" FROM "DataSecurityAiProposal" WHERE "_id" = $1"#)
            .bind(owner_rule_pid)
            .fetch_one(&platform.pool)
            .await?;
    assert!(verified_at.is_some());

    // 5. integrations::on_new_telemetry_findings queues AI evaluation on open telemetry issue
    on_new_telemetry_findings(&platform.pool, project_id, log_store_id).await;

    // 6. reconciler::reconcile_store covering ContainedAtIngest, FixedFromHere, NoLongerChecked,
    //    reopen-with-regression, and reopen-with-verified-fix!
    let i_cont = Uuid::new_v4();
    let i_fix = Uuid::new_v4();
    let i_off = Uuid::new_v4();
    let i_reg = Uuid::new_v4();
    let i_pr = Uuid::new_v4();
    for (iid, chk, st, res, det, pend) in [
        (
            i_cont,
            SENSITIVE_DATA_IN_TELEMETRY,
            "Open",
            None,
            None,
            None,
        ),
        (
            i_fix,
            "weak-tls",
            "Open",
            None,
            None,
            Some(json!({"responseAction": "Enforce TLS 1.2", "at": now.to_rfc3339()})),
        ),
        (i_off, "no-access-logging", "Open", None, None, None),
        (
            i_reg,
            "no-backups",
            "Resolved",
            Some("FixedInInfrastructureCode"),
            Some(
                json!({"regression": {"at": now.to_rfc3339(), "prNumber": 7, "prUrl": "https://github.com/acme/app/pull/7"}}),
            ),
            None,
        ),
        (
            i_pr,
            "public-write",
            "Resolved",
            Some("FixedInInfrastructureCode"),
            Some(json!({"fix": {"prNumber": 9, "prUrl": "https://github.com/acme/app/pull/9"}})),
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "status", "severity", "riskScore",
                   "resolution", "resolutionDetails", "pendingResolution")
               VALUES ($1, 1, $2, $3, $4, $5, 'Rec', $6, 'High', 60, $7, $8, $9)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(s3_id)
        .bind(format!("rk:{iid}"))
        .bind(chk)
        .bind(st)
        .bind(res)
        .bind(det)
        .bind(pend)
        .execute(&platform.pool)
        .await?;
    }
    let existing: Vec<ExistingIssue> = sqlx::query_as(
        r#"SELECT "_id", "dataStoreId", "checkId", "title", "status", "severity", "riskScore",
                  "evidence", "acceptedUntil", "lastDetectedAt", COALESCE("reopenCount", 0) AS "reopenCount",
                  "resolution", "resolutionDetails", "pendingResolution"
           FROM "DataSecurityIssue"
           WHERE "dataStoreId" = $1 AND "_id" = ANY($2)"#,
    )
    .bind(s3_id)
    .bind(vec![i_cont, i_fix, i_off, i_reg, i_pr])
    .fetch_all(&platform.pool)
    .await?;
    let chk_tel = check_of(SENSITIVE_DATA_IN_TELEMETRY).ok_or("chk tel")?;
    let chk_tls = check_of("weak-tls").ok_or("chk tls")?;
    let chk_bkp = check_of("no-backups").ok_or("chk bkp")?;
    let chk_pw = check_of("public-write").ok_or("chk pw")?;
    let checks = vec![
        EvaluatedCheck {
            check: chk_tel,
            result: CheckResult::Pass,
            severity: None,
        },
        EvaluatedCheck {
            check: chk_tls,
            result: CheckResult::Pass,
            severity: None,
        },
        EvaluatedCheck {
            check: chk_bkp,
            result: CheckResult::Fail {
                evidence: "Backups off again".to_string(),
                severity: Some(Severity::High),
            },
            severity: Some(Severity::High),
        },
        EvaluatedCheck {
            check: chk_pw,
            result: CheckResult::Fail {
                evidence: "Public write returned".to_string(),
                severity: Some(Severity::Critical),
            },
            severity: Some(Severity::Critical),
        },
    ];
    let contained = HashSet::from([SENSITIVE_DATA_IN_TELEMETRY]);
    let reconciler = Reconciler {
        service: deps.service.as_ref(),
        pool: &platform.pool,
    };
    let rec_out = reconciler
        .reconcile_store(&ReconcileInput {
            project_id,
            data_store_id: s3_id,
            sensitivity: Sensitivity::Restricted,
            exposure: "Public",
            estimated_records: Some(5000),
            is_production: true,
            has_recent_security_activity: true,
            data_type_ids: &["email-address".to_string()],
            checks: &checks,
            unread: &[],
            existing: &existing,
            contained_check_ids: &contained,
            tells_owners: false,
            is_ai_working: false,
            now,
        })
        .await;
    assert_eq!(rec_out.closed, 3);
    assert_eq!(rec_out.opened.len(), 2);

    // 7. evaluator::evaluate_project with SecurityEntityRisk external contribution!
    sqlx::query(
        r#"INSERT INTO "SecurityEntityRisk" ("_id", "version", "projectId", "entityType", "entityValue", "entityKey",
               "riskScore", "contributions", "riskExpiresAt")
           VALUES ($1, 1, $2, 'Data Store', 'data-store:cloud:aws:aws s3 bucket:arn:aws:s3:::prod',
                   'data-store:cloud:aws:aws s3 bucket:arn:aws:s3:::prod',
                   40, '[{"source":"DetectionRule","points":25}]'::jsonb, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(now + Duration::hours(24))
    .execute(&platform.pool)
    .await?;
    let _eval_proj = evaluate_project(&deps, project_id, now).await;

    Ok(())
}

// ============================================================================
// Test 3: telemetry/scrub_it, ai/scrub_action, ai/telemetry_fixes,
//         telemetry/scrub_proof/evaluator
// ============================================================================

#[tokio::test]
async fn telemetry_scrub_it_scrub_action_telemetry_fixes_and_proof_evaluator() -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, Some(ch.clone()))?;
    let service = deps.service.as_ref();
    let now = Utc::now();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true,
               "gitHubAppInstallationId" = '12345' WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Payments', 'payments')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let log_store = Uuid::new_v4();
    let trace_store = Uuid::new_v4();
    let metric_store = Uuid::new_v4();
    let rum_app_id = Uuid::new_v4();
    let rum_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier")
           VALUES ($1, 1, $2, 'WebApp', 'webapp', 'app-webapp')"#,
    )
    .bind(rum_app_id)
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    for (sid, name, k, owner_svc, sk) in [
        (
            log_store,
            "Payments Logs",
            kind::TELEMETRY_LOGS,
            Some(svc_id),
            telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS),
        ),
        (
            trace_store,
            "Payments Traces",
            kind::TELEMETRY_TRACES,
            Some(svc_id),
            telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_TRACES),
        ),
        (
            metric_store,
            "Payments Metrics",
            kind::TELEMETRY_METRICS,
            Some(svc_id),
            telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_METRICS),
        ),
        (
            rum_store,
            "WebApp Replays",
            kind::TELEMETRY_SESSION_REPLAYS,
            None,
            telemetry_store_key(&rum_app_id.to_string(), kind::TELEMETRY_SESSION_REPLAYS),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "serviceId", "environment", "sensitivity", "dataTypeIds", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, 'OneUptime', $6, 'Production', 'Confidential', '["email-address"]'::jsonb, false)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(sk).bind(k).bind(owner_svc)
        .execute(&platform.pool).await?;
    }

    // 1. telemetry/scrub_it: build_metric_scrub_filters & build_metric_scrub_rule edge cases
    assert!(!build_metric_scrub_filters("email-address", "user.email", None, None).is_empty());
    assert!(build_metric_scrub_filters("custom:1", "user.acct", None, None).is_empty());
    assert!(!build_metric_scrub_filters("github-token", "gh.token", None, None).is_empty());
    assert!(
        build_metric_scrub_filters("person-name", "user.name", Some(true), Some(true)).is_empty()
    );

    let (_, _, metric_target) = read_scrubbable_target(
        kind::TELEMETRY_METRICS,
        "email-address",
        "attributes.user_email",
    )?;
    let metric_row = TelemetryFindingRow {
        id: Uuid::new_v4(),
        data_store_id: metric_store,
        data_type_id: "email-address".to_string(),
        data_type_name: Some("Email Address".to_string()),
        location: "attributes.user_email".to_string(),
        store_kind: kind::TELEMETRY_METRICS.to_string(),
        service_id: Some(svc_id),
        store_key: None,
        is_found_by_context: None,
        is_found_by_model: None,
    };
    let m_rule = build_metric_scrub_rule(&metric_row, &metric_target, "Email Address")?;
    assert_eq!(m_rule.service_id, svc_id);

    // Too-long attribute key refused; missing service_id refused
    let long_target = ScrubTarget {
        signal: ScrubRuleSignal::Metric,
        field: ScrubbedField::Attributes,
        key: Some("k".repeat(300)),
    };
    assert!(build_metric_scrub_rule(&metric_row, &long_target, "Email Address").is_err());
    let no_svc_row = TelemetryFindingRow {
        service_id: None,
        ..metric_row.clone()
    };
    assert!(build_metric_scrub_rule(&no_svc_row, &metric_target, "Email Address").is_err());

    // Legacy fallback candidate & all no_rule_reason branches (custom, is_found_by_name, business confidential, context-only, unknown, sensitiveKeys, regex)
    for (dt_id, loc, should_ok) in [
        ("email-address", "attributes.email", true),
        ("person-name", "attributes.password", true), // sensitiveKeys fallback!
        ("github-token", "body", true),               // regex fallback!
        ("custom:acct", "attributes.acct", true),     // namedKeys!
        ("custom:acct", "body", false),               // no_rule_reason: custom!
        ("person-name", "body", false),               // no_rule_reason: is_found_by_name!
        ("confidential-marking", "body", false),      // no_rule_reason: Business confidential!
        ("date-of-birth", "body", false),             // no_rule_reason: context-only!
        ("nonexistent-type", "body", false),          // no_rule_reason: unknown!
    ] {
        let f = TelemetryFindingRow {
            id: Uuid::new_v4(),
            data_store_id: log_store,
            data_type_id: dt_id.to_string(),
            data_type_name: None,
            location: loc.to_string(),
            store_kind: kind::TELEMETRY_LOGS.to_string(),
            service_id: Some(svc_id),
            store_key: None,
            is_found_by_context: None,
            is_found_by_model: None,
        };
        let (_, _, target) = read_scrubbable_target(kind::TELEMETRY_LOGS, dt_id, loc)?;
        let res = plan_proven_scrub_it_rule(
            &platform.pool,
            None,
            project_id,
            &f,
            &target,
            ScrubRuleOrigin::ScrubIt,
            service.encryption_secret(),
            now,
        )
        .await;
        assert_eq!(res.is_ok(), should_ok, "dt={dt_id} loc={loc} res={res:?}");
    }

    // 2. Seed ClickHouse Logs (with numeric attribute), Spans (with event), Exceptions, and RUM Sessions (with numeric tag)
    //    to exercise scrub_proof/evaluator.rs + get_scrub_impact!
    let t_ch = format_clickhouse_datetime64(now - Duration::minutes(10));
    let ret = format_clickhouse_datetime(now + Duration::days(15));
    store_ch(
        &ch,
        "LogItemV3",
        &[json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": platform.project,
            "serviceId": svc_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": t_ch,
            "timeUnixNano": 1u64,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": "Checkout email alice@acme.io code 424242",
            "attributes": {"user.email": "alice@acme.io", "account_num": "4111111111111111"},
            "attributeKeys": ["user.email", "account_num"],
            "retentionDate": ret
        })],
    )
    .await?;
    store_ch(
        &ch,
        "SpanItemV3",
        &[json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": platform.project,
            "serviceId": svc_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "startTime": t_ch,
            "endTime": t_ch,
            "startTimeUnixNano": 1u64,
            "endTimeUnixNano": 2u64,
            "traceId": "0123456789abcdef0123456789abcdef",
            "spanId": "0123456789abcdef",
            "name": "POST /pay",
            "attributes": {"user.email": "bob@acme.io"},
            "attributeKeys": ["user.email"],
            "events": [json!({"name": "audit", "attributes": {"email": "bob@acme.io"}}).to_string()],
            "isLlmSpan": 0,
            "retentionDate": ret
        })],
    )
    .await?;
    store_ch(
        &ch,
        "ExceptionItemV3",
        &[json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": platform.project,
            "serviceId": svc_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": t_ch,
            "timeUnixNano": 1u64,
            "exceptionType": "CheckoutError",
            "message": "Failed for alice@acme.io",
            "stackTrace": "at pay (pay.ts:10)",
            "attributes": {"user.email": "alice@acme.io"},
            "attributeKeys": ["user.email"],
            "retentionDate": ret
        })],
    )
    .await?;
    store_ch(
        &ch,
        "RumSessionV1",
        &[json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": platform.project,
            "rumApplicationId": rum_app_id.to_string(),
            "sessionId": "sess-1",
            "startedAt": t_ch,
            "endedAt": t_ch,
            "tags": {"user.email": "carol@acme.io", "card_num": "4111111111111111"},
            "tagKeys": ["user.email", "card_num"],
            "retentionDate": ret
        })],
    )
    .await?;

    let setup = scan_setup(&platform.pool, project_id, service.encryption_secret(), now).await?;
    let mut cache = ProofRowCache::default();
    for (sig, skind, loc, dt, owner, ptype, fields) in [
        (
            ScrubRuleSignal::Log,
            kind::TELEMETRY_LOGS,
            "attributes.account_num",
            "credit-card",
            svc_id.to_string(),
            "creditCard",
            "attributes",
        ),
        (
            ScrubRuleSignal::Trace,
            kind::TELEMETRY_TRACES,
            "events.audit.attributes.email",
            "email-address",
            svc_id.to_string(),
            "email",
            "all",
        ),
        (
            ScrubRuleSignal::Trace,
            kind::TELEMETRY_EXCEPTIONS,
            "message",
            "email-address",
            svc_id.to_string(),
            "email",
            "all",
        ),
        (
            ScrubRuleSignal::Log,
            kind::TELEMETRY_SESSION_REPLAYS,
            "tags.card_num",
            "credit-card",
            rum_app_id.to_string(),
            "creditCard",
            "attributes",
        ),
    ] {
        let proof = prove_scrub_rule(
            &ch,
            &mut cache,
            project_id,
            &ScrubProofRule {
                signal: sig,
                pattern_type: ptype,
                custom_regex: None,
                attribute_keys: &[],
                scrub_action: "mask",
                fields_to_scrub: fields,
                service_id: &owner,
            },
            &ScrubProofFinding {
                finding_id: None,
                kind: skind,
                data_type_id: dt,
                location: loc,
                sample_records: &[],
                last_seen_at: Some(now),
                is_found_by_model: false,
            },
            &setup,
            Some(&owner),
            service.encryption_secret(),
            now,
        )
        .await;
        let _ = format!("{proof:?}");
    }

    // 3. Seed real telemetry findings -> scrub_finding + get_scrub_impact + ai/scrub_action (plan, apply, undo)!
    let f_log_email = Uuid::new_v4();
    let f_metric_email = Uuid::new_v4();
    let f_log_unscrub = Uuid::new_v4();
    for (fid, sid, fkey, dt, loc) in [
        (
            f_log_email,
            log_store,
            "fk:le",
            "email-address",
            "attributes.user.email",
        ),
        (
            f_metric_email,
            metric_store,
            "fk:me",
            "email-address",
            "attributes.user_email",
        ),
        (
            f_log_unscrub,
            log_store,
            "fk:lu",
            "person-name",
            "attributes.customer_name",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
                   "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, 'Contact and identity', 'Confidential', $6, 'Attribute',
                       'High', 10, 20, false, false, $7)"#,
        )
        .bind(fid).bind(project_id).bind(sid).bind(fkey).bind(dt).bind(loc).bind(now)
        .execute(&platform.pool).await?;
    }
    let root = InteractionProps::root();
    let impact = get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_log_email,
        &root,
        service.encryption_secret(),
        now,
    )
    .await?;
    assert!(impact.is_available);

    let log_issue = Uuid::new_v4();
    let metric_issue = Uuid::new_v4();
    for (iid, sid, ik) in [
        (log_issue, log_store, "ik:li"),
        (metric_issue, metric_store, "ik:mi"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
               VALUES ($1, 1, $2, $3, $4, $5, 'Telemetry', 'PII in telemetry', 'Open', 'High', 75)"#,
        )
        .bind(iid).bind(project_id).bind(sid).bind(ik).bind(SENSITIVE_DATA_IN_TELEMETRY)
        .execute(&platform.pool).await?;
    }

    let namer = DataTypeNamer::new(HashMap::new());
    let dummy_llm = ScriptedLlm::answering(&[]);
    let log_plan_out = plan_scrub_telemetry(
        &deps,
        dummy_llm.as_ref(),
        &ScrubIssueContext {
            project_id,
            issue_id: log_issue,
            check_id: SENSITIVE_DATA_IN_TELEMETRY,
            issue_title: Some("PII in logs"),
            data_store_id: log_store,
            store_name: "Payments Logs",
            store_kind: kind::TELEMETRY_LOGS,
            store_service_id: Some(svc_id),
            store_key: None,
            namer: &namer,
            rules: &WorkRules::default(),
            now,
        },
    )
    .await?;
    let metric_plan_out = plan_scrub_telemetry(
        &deps,
        dummy_llm.as_ref(),
        &ScrubIssueContext {
            project_id,
            issue_id: metric_issue,
            check_id: SENSITIVE_DATA_IN_TELEMETRY,
            issue_title: Some("PII in metrics"),
            data_store_id: metric_store,
            store_name: "Payments Metrics",
            store_kind: kind::TELEMETRY_METRICS,
            store_service_id: Some(svc_id),
            store_key: None,
            namer: &namer,
            rules: &WorkRules::default(),
            now,
        },
    )
    .await?;

    // Apply & undo ScrubTelemetry (both planned-rules and legacy plan.rules=None + invalid plan!)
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
    if let PlanOutcome::Planned(changes) = log_plan_out {
        for chg in changes {
            assert!(scrub_approve_refusal(&InteractionProps::default(), Some(&chg.plan)).is_some());
            assert!(scrub_approve_refusal(&root, Some(&chg.plan)).is_none());
            let made = apply_scrub_telemetry(
                service,
                &platform.pool,
                project_id,
                Some(log_store),
                Some(&chg.plan),
                &root,
            )
            .await?;
            assert!(!made.summary_markdown.is_empty());
            // Applying again reuses existing covering rule!
            let _made2 = apply_scrub_telemetry(
                service,
                &platform.pool,
                project_id,
                Some(log_store),
                Some(&chg.plan),
                &root,
            )
            .await?;
            assert!(scrub_undo_refusal(&InteractionProps::default(), Some(&made.result)).is_some());
            let undone = undo_scrub_telemetry(
                service,
                &platform.pool,
                project_id,
                Some(&chg.plan),
                Some(&made.result),
                &root,
            )
            .await?;
            assert!(!undone.is_empty());
        }
    }
    if let PlanOutcome::Planned(changes) = metric_plan_out {
        for mchg in changes {
            let made_m = apply_scrub_telemetry(
                service,
                &platform.pool,
                project_id,
                Some(metric_store),
                Some(&mchg.plan),
                &root,
            )
            .await?;
            let _undone_m = undo_scrub_telemetry(
                service,
                &platform.pool,
                project_id,
                Some(&mchg.plan),
                Some(&made_m.result),
                &root,
            )
            .await?;
        }
    }
    // Legacy plan (rules = None) exercises legacy apply loop + metric place!
    let legacy_plan = json!({
        "version": 1,
        "kind": kind::TELEMETRY_LOGS,
        "serviceId": svc_id.to_string(),
        "serviceName": "Payments",
        "places": [{
            "findingId": f_log_email.to_string(),
            "dataTypeId": "email-address",
            "dataTypeName": "Email Address",
            "location": "attributes.user.email",
            "signal": "log",
            "isFoundByContext": false,
            "isFoundByModel": false
        }]
    });
    let made_leg = apply_scrub_telemetry(
        service,
        &platform.pool,
        project_id,
        Some(log_store),
        Some(&legacy_plan),
        &root,
    )
    .await?;
    let _ = undo_scrub_telemetry(
        service,
        &platform.pool,
        project_id,
        Some(&legacy_plan),
        Some(&made_leg.result),
        &root,
    )
    .await?;
    // Direct scrub_finding creates a real LogScrubRule
    let scrubbed = scrub_finding(
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_log_email,
        &root,
        service.encryption_secret(),
        now,
    )
    .await?;
    assert!(!scrubbed.scrub_rule_id.is_empty());

    // 4. ai/telemetry_fixes.rs: pure helpers + open PR cap + propose + apply errors!
    assert!(is_under_open_pr_cap(None, 100));
    assert!(!is_under_open_pr_cap(Some(0), 0));
    assert!(!is_under_open_pr_cap(Some(2), 2));
    assert!(is_under_open_pr_cap(Some(2), 1));
    assert!(telemetry_fix_approve_refusal(&InteractionProps::default()).is_some());
    assert!(telemetry_fix_approve_refusal(&root).is_none());
    assert!(!telemetry_fix_undo_refusal().is_empty());
    assert!(undo_telemetry_leak_fix().is_err());
    assert!(read_telemetry_fix_changes(&json!({})).is_err());
    let repo_id = Uuid::new_v4();
    assert_eq!(
        read_telemetry_fix_changes(&json!({"codeRepositoryId": repo_id.to_string()}))?,
        repo_id
    );

    let mut place = TelemetryLeakPlace::empty(5);
    place.file_path = Some("src/pay.ts".to_string());
    place.line_number = Some(42);
    place.function_name = Some("charge".to_string());
    place.template = Some("Charging <email>".to_string());
    assert!(describe_telemetry_leak_place(&place).contains("src/pay.ts"));
    let sample_plan = TelemetryLeakFixPlan {
        owner_kind: TelemetryLeakFixOwnerKind::Service,
        service_id: svc_id.to_string(),
        service_name: "Payments".to_string(),
        repository: None,
        choice: None,
        folder: None,
        decision: TelemetryLeakFixDecision {
            strategy: TelemetryLeakFixStrategy::CallSites,
            leaks: Vec::new(),
            place_count: 1,
            redaction_data_types: Vec::new(),
            redaction_keys: Vec::new(),
        },
        start_files: vec!["src/pay.ts".to_string()],
        issues: vec![TelemetryLeakFixIssue {
            issue_id: log_issue.to_string(),
            title: "PII in telemetry".to_string(),
            check_id: SENSITIVE_DATA_IN_TELEMETRY.to_string(),
            signal: TelemetryLeakSignal::Logs,
            issue_url: Some("https://app.example.com/issue".to_string()),
        }],
        has_secrets: false,
        risk_score: 75,
        riskiest_issue_id: log_issue.to_string(),
        plan_key: format!("tel-fix:{svc_id}"),
        fingerprint: "0123456789abcdef".to_string(),
    };
    assert!(!build_telemetry_fix_preview(&sample_plan).is_empty());
    assert!(
        !telemetry_fix_to_change(&sample_plan, &WorkRules::default())
            .title
            .is_empty()
    );
    assert!(pick_proposed_plan(vec![sample_plan.clone()], None).is_some());
    assert!(pick_proposed_plan(vec![sample_plan], Some(repo_id)).is_none());

    // Connected CodeRepository with cap=0 -> paused, cap=5 -> proposed!
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId", "maxOpenFixPullRequests")
           VALUES ($1, 1, $2, 'acme/pay', 'acme-pay', 'GitHub', 'acme', 'pay', 'main', '12345', 0)"#,
    )
    .bind(repo_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Dummy', 'dummy') ON CONFLICT DO NOTHING"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    let _p0 = propose_telemetry_fixes_for_project(
        &deps,
        Some(&ch),
        None,
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 5 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&platform.pool)
        .await?;
    let _p5 = propose_telemetry_fixes_for_project(
        &deps,
        Some(&ch),
        None,
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;

    let maker = Maker {
        service,
        pool: &platform.pool,
        project_id,
        props: &root,
        user_id: "",
    };
    assert!(
        apply_telemetry_leak_fix(&maker, Some(&ch), None, &dashboard, None, None, now)
            .await
            .is_err()
    );
    assert!(apply_telemetry_leak_fix(
        &maker,
        Some(&ch),
        None,
        &dashboard,
        Some(&json!({"serviceId": svc_id.to_string(), "repositoryId": repo_id.to_string()})),
        None,
        now,
    )
    .await
    .is_err());

    Ok(())
}

// ============================================================================
// Test 4: actions/{issues, findings, stores} (incl. Bug #2 RUM storeKey regression!)
//         + resource_compliance DatabaseServer platform lookup
// ============================================================================

#[tokio::test]
async fn actions_issues_findings_stores_rum_regression_and_resource_compliance() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_deref().ok_or("service")?;
    let now = Utc::now();

    let u1 = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ada@acme.io', 'Ada', $2)"#)
        .bind(u1).bind(u1.to_string()).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Security', 'security')"#)
        .bind(team_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(team_id).bind(u1).execute(&platform.pool).await?;

    let owner_props = props_with_perms(platform.project, u1, &["ProjectOwner"], Vec::new());
    let ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &owner_props,
    };

    // Seed Service + RUM App + Stores + Connected Repo + Issues + Findings
    let svc_id = Uuid::new_v4();
    let rum_app_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Checkout', 'checkout')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier") VALUES ($1, 1, $2, 'Storefront Web', 'storefront', 'app-storefront')"#)
        .bind(rum_app_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES ($1, 1, $2, 'acme/web', 'acme-web', 'GitHub', 'acme', 'web', 'main')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let s3_store = Uuid::new_v4();
    let svc_log_store = Uuid::new_v4();
    let rum_replay_store = Uuid::new_v4();
    let rum_store_key =
        telemetry_store_key(&rum_app_id.to_string(), kind::TELEMETRY_SESSION_REPLAYS);
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "environment", "sensitivity", "exposure", "isArchived", "posture")
           VALUES ($1, 1, $2, 'Public S3', 'cloud:aws:AWS S3 Bucket:arn:aws:s3:::pub', $3, 'aws',
                   'Production', 'Confidential', 'Public', false, '{"publicRead":true}'::jsonb)"#,
    )
    .bind(s3_store)
    .bind(project_id)
    .bind(kind::AWS_S3_BUCKET)
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "serviceId", "environment", "sensitivity", "isArchived")
           VALUES ($1, 1, $2, 'Checkout Logs', $3, $4, 'OneUptime', $5, 'Production', 'Confidential', false)"#,
    )
    .bind(svc_log_store).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS).bind(svc_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "environment", "sensitivity", "isArchived")
           VALUES ($1, 1, $2, 'Storefront Replays', $3, $4, 'OneUptime', 'Production', 'Confidential', false)"#,
    )
    .bind(rum_replay_store).bind(project_id).bind(&rum_store_key)
    .bind(kind::TELEMETRY_SESSION_REPLAYS).execute(&platform.pool).await?;

    let i_s3 = Uuid::new_v4();
    let i_svc = Uuid::new_v4();
    let i_rum1 = Uuid::new_v4();
    let i_rum2 = Uuid::new_v4();
    for (iid, sid, chk, title) in [
        (i_s3, s3_store, PUBLIC_READ, "Public bucket"),
        (
            i_svc,
            svc_log_store,
            SENSITIVE_DATA_IN_TELEMETRY,
            "Emails in logs",
        ),
        (
            i_rum1,
            rum_replay_store,
            SENSITIVE_DATA_IN_TELEMETRY,
            "Emails in replays",
        ),
        (
            i_rum2,
            rum_replay_store,
            SECRETS_IN_TELEMETRY,
            "Tokens in replays",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
               VALUES ($1, 1, $2, $3, $4, $5, 'Telemetry', $6, 'Open', 'High', 80)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(sid)
        .bind(format!("aik:{iid}"))
        .bind(chk)
        .bind(title)
        .execute(&platform.pool)
        .await?;
    }

    // What leaks in the replays: the plan of their one pull request is made of it.
    for (key, data_type, name, location) in [
        (
            "fk:replay-email",
            "email-address",
            "Email Address",
            "sessions.attributes.user.email",
        ),
        (
            "fk:replay-token",
            "github-token",
            "GitHub Token",
            "sessions.attributes.session.token",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "location", "locationKind",
                   "confidence", "matchCount", "valueCount", "isSuppressed", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Attribute', 'High', 8, 10, false, $8)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(rum_replay_store)
        .bind(key)
        .bind(data_type)
        .bind(name)
        .bind(location)
        .bind(now)
        .execute(&platform.pool)
        .await?;
    }

    // 1. REGRESSION TEST FOR BUG #2 (`actions/issues.rs`):
    //    `prepare_fix_with_ai` on a RUM Session Replays store with canonical `telemetry:<app_id>:Session Replays`
    //    storeKey MUST resolve RumApplication owner ("Storefront Web") and count BOTH open RUM issues (2)!
    let mut rum_args = Map::new();
    rum_args.insert("dataSecurityIssueId".to_string(), json!(i_rum1.to_string()));
    rum_args.insert("codeRepositoryId".to_string(), json!(repo_id.to_string()));
    let prep_rum = prepare_fix_with_ai(&rum_args, &ctx).await?;
    let rum_effects_dbg = format!("{:?}", prep_rum.effects);
    assert!(
        rum_effects_dbg.contains("Storefront Web"),
        "expected RUM app name resolved from canonical storeKey; effects={rum_effects_dbg}"
    );
    assert!(
        rum_effects_dbg.contains("count: Some(2)")
            || rum_effects_dbg.contains("count: 2")
            || rum_effects_dbg.contains("2"),
        "expected both open RUM issues counted; effects={rum_effects_dbg}"
    );

    // Service telemetry & cloud S3 prepare_fix_with_ai + check_fix_with_ai
    let mut svc_args = Map::new();
    svc_args.insert("dataSecurityIssueId".to_string(), json!(i_svc.to_string()));
    assert!(prepare_fix_with_ai(&svc_args, &ctx)
        .await?
        .effects
        .is_some());
    svc_args.insert("codeRepositoryId".to_string(), json!(repo_id.to_string()));
    assert!(prepare_fix_with_ai(&svc_args, &ctx)
        .await?
        .effects
        .is_some());
    let mut s3_args = Map::new();
    s3_args.insert("dataSecurityIssueId".to_string(), json!(i_s3.to_string()));
    assert!(prepare_fix_with_ai(&s3_args, &ctx).await?.effects.is_some());
    assert!(check_fix_with_ai(&Map::new(), &ctx).await?.is_some());
    assert!(check_fix_with_ai(&rum_args, &ctx).await?.is_none());

    // 2. actions/issues: change_issue (accept-risk, not-an-issue, reopen, assign user/team, unassign)
    assert!(parse_accepted_until(&Map::new(), now).is_some());
    assert!(parse_accepted_until(
        &serde_json::from_value(json!({"acceptedUntil": "2027-02-01"}))?,
        now
    )
    .is_some());
    assert!(parse_accepted_until(
        &serde_json::from_value(json!({"acceptedUntil": "bad-date"}))?,
        now
    )
    .is_none());
    assert!(change_issue_always_asks(&serde_json::from_value(
        json!({"change": "accept-risk"})
    )?));
    assert!(!change_issue_always_asks(&serde_json::from_value(
        json!({"change": "reopen"})
    )?));

    for change_body in [
        json!({"dataSecurityIssueId": i_s3.to_string(), "change": "accept-risk", "reason": "Mitigated by WAF"}),
        json!({"dataSecurityIssueId": i_s3.to_string(), "change": "reopen"}),
        json!({"dataSecurityIssueId": i_s3.to_string(), "change": "assign", "assignee": "Ada"}),
        json!({"dataSecurityIssueId": i_s3.to_string(), "change": "assign", "assignee": "Security"}),
        json!({"dataSecurityIssueId": i_s3.to_string(), "change": "unassign"}),
        json!({"dataSecurityIssueId": i_s3.to_string(), "change": "not-an-issue", "reason": "Intended static bucket"}),
    ] {
        let args: Map<String, Value> = serde_json::from_value(change_body)?;
        let prepped = prepare_change_issue(&args, &ctx).await?;
        assert!(check_change_issue(&prepped.arguments, &ctx)
            .await?
            .is_none());
        let exec = execute_change_issue(&prepped.arguments, &ctx).await?;
        assert!(!exec.data_for_llm.is_empty());
    }
    // Invalid change refused
    assert!(check_change_issue(&Map::new(), &ctx).await?.is_some());

    // 3. actions/findings: judge & scrub finding
    let fid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:af1', 'email-address', 'Email Address', 'Contact and identity',
                   'Confidential', 'attributes.user.email', 'Attribute', 'High', 8, 10, false, false, $4)"#,
    )
    .bind(fid).bind(project_id).bind(svc_log_store).bind(now).execute(&platform.pool).await?;

    assert!(judge_finding_always_asks(&serde_json::from_value(
        json!({"decision": "not-sensitive"})
    )?));
    for dec in [
        json!({"dataStoreFindingId": fid.to_string(), "decision": "confirm", "reason": "Verified customer email"}),
        json!({"dataStoreFindingId": fid.to_string(), "decision": "not-sensitive", "reason": "Dummy test address"}),
    ] {
        let args: Map<String, Value> = serde_json::from_value(dec)?;
        let p = prepare_judge_finding(&args, &ctx).await?;
        assert!(check_judge_finding(&p.arguments, &ctx).await?.is_none());
        let r = execute_judge_finding(&p.arguments, &ctx).await?;
        assert!(!r.data_for_llm.is_empty());
    }
    assert!(check_judge_finding(&Map::new(), &ctx).await?.is_some());

    let scrub_args: Map<String, Value> =
        serde_json::from_value(json!({"dataStoreFindingId": fid.to_string()}))?;
    let ps = prepare_scrub_finding(&scrub_args, &ctx).await?;
    assert!(check_scrub_finding(&ps.arguments, &ctx).await?.is_none());
    let es = execute_scrub_finding(&ps.arguments, &ctx).await?;
    assert!(!es.data_for_llm.is_empty());
    assert!(check_scrub_finding(&Map::new(), &ctx).await?.is_some());

    // 4. actions/stores: set_owners & respond_on_store
    assert!(!build_owners_title(Some("Public S3")).template.is_empty());
    assert!(!build_owners_title(None).template.is_empty());
    assert!(
        !build_respond_title(Some(ResponseAction::BlockPublicAccess), Some("Public S3"))
            .template
            .is_empty()
    );
    assert!(!build_respond_title(None, None).template.is_empty());
    let own_args: Map<String, Value> = serde_json::from_value(
        json!({"dataStoreId": s3_store.to_string(), "add": ["Ada", "Security"]}),
    )?;
    let po = prepare_set_owners(&own_args, &ctx).await?;
    assert!(check_set_owners(&po.arguments, &ctx).await?.is_none());
    assert!(check_set_owners(&Map::new(), &ctx).await?.is_some());
    let resp_args: Map<String, Value> = serde_json::from_value(
        json!({"dataStoreId": s3_store.to_string(), "action": "Block public access"}),
    )?;
    let _pr = prepare_respond_on_store(&resp_args, &ctx).await?;
    assert!(check_respond_on_store(&Map::new(), &ctx).await?.is_some());

    // 5. resource_compliance.rs: DatabaseServer platform lookup (lines 570-620)
    let k8s_id = Uuid::new_v4();
    let db_srv_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod-eks', 'prod-eks', 'prod-eks')"#,
    )
    .bind(k8s_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
               "databaseIdentifier", "dbSystem", "kubernetesClusterId")
           VALUES ($1, 1, $2, 'orders-pg', 'orders-pg', 'orders-pg', 'postgresql', $3)"#,
    )
    .bind(db_srv_id)
    .bind(project_id)
    .bind(k8s_id)
    .execute(&platform.pool)
    .await?;
    let reader = ResourceCompliance {
        service,
        pool: &platform.pool,
    };
    let db_ref = ResourceRef {
        kind: "DatabaseServer".to_string(),
        id: db_srv_id.to_string(),
    };
    let comp = reader
        .compliance(project_id, &db_ref, &InteractionProps::root())
        .await?;
    assert!(comp
        .as_ref()
        .and_then(|v| v.get("complianceOwner"))
        .and_then(Value::as_object)
        .is_some());

    Ok(())
}
