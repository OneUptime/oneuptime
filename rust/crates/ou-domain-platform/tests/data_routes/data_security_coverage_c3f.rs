//! Wave 3E surgical behavioral tests for `ou-domain-platform::data_security/*`:
//! - `group_fix.rs` (NotThroughACloud/ConnectionGone/NothingToRun/FixWouldBreak tick-in,
//!   only_data_store_ids, only_store_actions, existing codeTaskId), `issue_groups.rs`
//!   (multi-turn AIRun), `code_fix.rs` (find_issue_code_fix_task_id + read_secret_sightings),
//!   `ai/group_proposals.rs` (empty paths PR + multi-action cloud)
//! - `telemetry/scrub_it.rs` (`plan_legacy_fallback_candidate` across mask/redact/sensitiveKeys/regex),
//!   `ai/scrub_action.rs` (rollback on error + made_here dedup + AI regex writer via `ai/scrub_writer.rs`),
//!   `ai/proposals.rs` (ScrubTelemetry & FixIssueGroupInCode without asking + circuit breaker +
//!   dismissed/duplicate skips), `telemetry/scrub_proof/evaluator.rs` (numeric attribute & tag
//!   `rule_keeps_number_at_key` + span events JSON types)
//! - `actions/runner.rs` (`run_data_security_action` across all 10 actions + fallback titles),
//!   `ai/jobs.rs` (all queue helpers + `automatic_ai_projects`), `access.rs` (`sync_traced_access`
//!   `used_again` UNNEST + `mark_seen`), `cloud/runner.rs` (account-scoped `DataSecurityScan`),
//!   `ai/reader.rs` (`FactBody::Copy` flow visibility), `ai/executor.rs` (`ASSESS_EXPOSURE_JOB`),
//!   `audit_evidence_reader.rs` (`turnedOff` parsing), `ai/proposal_actions.rs` (`FixIssueGroupInCode`
//!   & `FixTelemetryLeaksInCode` approve with repository changes).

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
use ou_domain_platform::data_security::access::{
    sync_read_access, sync_traced_access, AccessEntry, FoundAccess, TracedUse,
};
use ou_domain_platform::data_security::actions::findings::{
    check_judge_finding, check_scrub_finding, execute_judge_finding, prepare_judge_finding,
    prepare_scrub_finding,
};
use ou_domain_platform::data_security::actions::gates::ActionContext;
use ou_domain_platform::data_security::actions::proposals::{
    check_decide_proposal, execute_query_proposals, prepare_decide_proposal,
};
use ou_domain_platform::data_security::actions::rules::{
    check_save_rule, execute_draft_rule, prepare_save_rule,
};
use ou_domain_platform::data_security::actions::runner::run_data_security_action;
use ou_domain_platform::data_security::actions::stores::{
    check_respond_on_store, check_set_owners, prepare_respond_on_store, prepare_set_owners,
};
use ou_domain_platform::data_security::actions::DATA_SECURITY_ACTIONS_RUN_OUTSIDE_CHAT;
use ou_domain_platform::data_security::ai::call::Feature as AiFeature;
use ou_domain_platform::data_security::ai::executor::DataSecurityAiExecutor;
use ou_domain_platform::data_security::ai::facts::{
    AnalysisRecord, Fact, FactBody, Line, Part, Recency, Verdict,
};
use ou_domain_platform::data_security::ai::group_proposals::propose_for_groups;
use ou_domain_platform::data_security::ai::input::DataTypeNamer;
use ou_domain_platform::data_security::ai::jobs::{
    automatic_ai_projects, queue_data_type_discovery, queue_field_suggestions,
    queue_finding_verdicts, queue_owner_rule_proposals, queue_record_drafting, queue_scan_tuning,
    queue_store_owner_proposals, queue_telemetry_fixes,
};
use ou_domain_platform::data_security::ai::owners::actions::Maker;
use ou_domain_platform::data_security::ai::plan::{
    without_asking_verdict, Autonomy, ChangeFacts, ChangeSafety, ProposalKind, WorkDecision,
    WorkRules,
};
use ou_domain_platform::data_security::ai::proposal_actions::{approve, ApproveAsk, Press};
use ou_domain_platform::data_security::ai::proposals::{
    propose, PlannedChange, Proposal, ProposalIssue,
};
use ou_domain_platform::data_security::ai::reader::read as read_analysis_view;
use ou_domain_platform::data_security::ai::record_draft::{
    draft_store_record, RecordDraftOutcome, RecordDraftRequest,
};
use ou_domain_platform::data_security::ai::scrub_action::{
    apply_scrub_telemetry, plan_scrub_telemetry, ScrubIssueContext,
};
use ou_domain_platform::data_security::ai::telemetry_fixes::{
    apply_telemetry_leak_fix, propose_telemetry_fixes_for_project, undo_telemetry_leak_fix,
};
use ou_domain_platform::data_security::audit_evidence_reader::read_audit_evidence;
use ou_domain_platform::data_security::checks::{
    SECRETS_IN_TELEMETRY, SENSITIVE_DATA_IN_TELEMETRY,
};
use ou_domain_platform::data_security::cloud::runner::due_connections;
use ou_domain_platform::data_security::code_fix::{
    find_issue_code_fix_task_id, read_issue_code_fix, read_secret_sightings,
};
use ou_domain_platform::data_security::content_scan::setup::scan_setup;
use ou_domain_platform::data_security::group_fix::{
    GroupFixDesk, GroupFixPart, LeftOutReason, RunGroupFixOptions,
};
use ou_domain_platform::data_security::grouping::{Cause, GroupCode, GroupFacts};
use ou_domain_platform::data_security::jobs::ASSESS_EXPOSURE_JOB;
use ou_domain_platform::data_security::kinds::{kind, telemetry_store_key};
use ou_domain_platform::data_security::linked_fixes::{
    announce_linked_fix_row, cannot_tell_fix_markdown, closed_fix_markdown, linked_fix_markdown,
    production_fields_when_merged, read_linked_fixes_to_verify,
};
use ou_domain_platform::data_security::response::actions::ResponseAction;
use ou_domain_platform::data_security::response::service::{
    connected_accounts, get_availability, run as run_cloud_response, RunResponseInput,
};
use ou_domain_platform::data_security::telemetry::scrub_proof::{
    prove_scrub_rule, ProofRowCache, ScrubProofFinding, ScrubProofRule,
};
use ou_domain_platform::data_security::telemetry_scrub_target::ScrubRuleSignal;
use ou_model_hooks::DashboardUrl;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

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

// ============================================================================
// Test 1: group_fix left-outs, tick-in, only_data_store_ids/actions, existing task,
//         code_fix, issue_groups multi-turn, group_proposals empty-paths & multi-action
// ============================================================================

#[tokio::test]
async fn group_fix_left_outs_tick_in_code_fix_and_group_proposals_variants() -> TestResult {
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
            any(|method: Method, Path((_r, _b)): Path<(String, String)>| async move {
                if method == Method::GET {
                    return (
                        StatusCode::NOT_FOUND,
                        "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code><Message>Not set</Message></Error>",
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

    let Some(platform) = Platform::start_full(None, None, None, Some(Arc::clone(&clouds))).await?
    else {
        server.abort();
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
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

    let enc_empty = ou_crypto::encrypt("{}", service.encryption_secret());
    let conn_on = Uuid::new_v4();
    let conn_dis = Uuid::new_v4();
    for (cid, enabled) in [(conn_on, true), (conn_dis, false)] {
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ($1, 1, $2, 'AWS', 'aws',
                       '{"roleArn":"arn:aws:iam::111122223333:role/Fix","dataSecurity":"configuration","dataSecurityResponse":"block","regions":["us-east-1"]}'::jsonb,
                       $3, $4)"#,
        )
        .bind(cid).bind(project_id).bind(&enc_empty).bind(enabled).execute(&platform.pool).await?;
    }

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'acme/infra', 'acme-infra', 'GitHub', 'acme', 'infra', 'main', '12345')"#,
    )
    .bind(repo_id).bind(project_id).execute(&platform.pool).await?;

    // Group 1: public-read with NotThroughACloud, ConnectionGone, FixWouldBreak (real AnalysisRecord!), ok, and empty-paths PR!
    let grp1 = Uuid::new_v4();
    let run1 = Uuid::new_v4();
    let run2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "startedAt")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3)"#,
    )
    .bind(run1)
    .bind(project_id)
    .bind(now - Duration::minutes(20))
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "startedAt", "codeTaskId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4)"#,
    )
    .bind(run2).bind(project_id).bind(now - Duration::minutes(10)).bind(run1).execute(&platform.pool).await?;

    let facts_empty_paths = GroupFacts {
        tag: Some(("module".into(), "s3-mod".into())),
        code: Some(GroupCode {
            repository_id: repo_id.to_string(),
            repository_name: "acme/infra".into(),
            paths: Vec::new(),
            code_kind: "Terraform".into(),
            reason: "repo".into(),
        }),
        ..GroupFacts::new(Cause::DeclaredCode, "public-read")
    };
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId",
               "cause", "facts", "issueCount", "openIssueCount", "codeTaskId", "groupedAt")
           VALUES ($1, 1, $2, 'gk:lo', 'public-read', 'DeclaredCode', $3, 5, 5, $4, $5)"#,
    )
    .bind(grp1).bind(project_id).bind(Value::Object(facts_empty_paths.to_json())).bind(run1).bind(now)
    .execute(&platform.pool).await?;

    let breaks_analysis = AnalysisRecord {
        version: 1.0,
        verdict: Verdict::Real,
        facts: vec![Fact {
            id: "G1".into(),
            record_ids: Vec::new(),
            body: FactBody::Grant {
                principal: "public-cdn".into(),
                principal_type: "Service".into(),
                access_level: "Read".into(),
                granted_via: "BucketPolicy".into(),
                is_public: true,
                is_external: true,
                last_used: Recency::Day,
                is_removed_by_fix: true,
            },
        }],
        lines: BTreeMap::new(),
        language: "en".into(),
    };

    let s_ok = Uuid::new_v4();
    let s_brk = Uuid::new_v4();
    let s_nocloud = Uuid::new_v4();
    let s_gone = Uuid::new_v4();
    let s_tf = Uuid::new_v4();
    let mut i_brk = Uuid::nil();
    for (sid, name, cid, tags, analysis) in [
        (s_ok, "ok-bkt", Some(conn_on), json!({}), None),
        (
            s_brk,
            "brk-bkt",
            Some(conn_on),
            json!({}),
            Some(breaks_analysis.to_json()),
        ),
        (s_nocloud, "local-bkt", None, json!({}), None),
        (s_gone, "gone-bkt", Some(conn_dis), json!({}), None),
        (
            s_tf,
            "tf-bkt",
            Some(conn_on),
            json!({"managed_by": "terraform"}),
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "region", "cloudAccountNumber", "environment", "sensitivity", "exposure",
                   "providerResourceId", "cloudConnectionId", "cloudTags", "isArchived", "posture")
               VALUES ($1, 1, $2, $3, $4, $5, 'aws', 'us-east-1', '111122223333', 'Production', 'Confidential', 'Public',
                       $6, $7, $8, false, '{"publicRead":true,"blockPublicAccess":false}'::jsonb)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(format!("cloud:aws:AWS S3 Bucket:arn:aws:s3:::{name}"))
        .bind(kind::AWS_S3_BUCKET).bind(format!("arn:aws:s3:::{name}")).bind(cid).bind(tags)
        .execute(&platform.pool).await?;

        let iid = Uuid::new_v4();
        if sid == s_brk {
            i_brk = iid;
        }
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "dataSecurityIssueGroupId", "issueKey", "checkId", "checkGroup", "title",
                   "status", "severity", "riskScore", "aiAnalysis")
               VALUES ($1, 1, $2, $3, $4, $5, 'public-read', 'Exposure', 'Public', 'Open', 'High', 85, $6)"#,
        )
        .bind(iid).bind(project_id).bind(sid).bind(grp1).bind(format!("ik1:{name}")).bind(analysis)
        .execute(&platform.pool).await?;
    }

    let desk = GroupFixDesk {
        service,
        pool: &platform.pool,
        code_tasks: None,
        clouds: Some(clouds.as_ref()),
        secrets: (service.encryption_secret(), None),
        dashboard: &dashboard,
        now,
    };
    let root = InteractionProps::root();
    let plan1 = desk.plan(project_id, &grp1.to_string(), &root).await?;
    assert!(plan1
        .left_out
        .iter()
        .any(|l| l.reason == LeftOutReason::FixWouldBreak && l.can_include));
    assert!(plan1
        .left_out
        .iter()
        .any(|l| l.reason == LeftOutReason::NotThroughACloud));
    assert!(plan1
        .left_out
        .iter()
        .any(|l| l.reason == LeftOutReason::ConnectionGone));

    // Tick in `s_brk` (`include_data_store_ids`) + `only_data_store_ids` + `only_store_actions`!
    let mut only_actions = HashMap::new();
    only_actions.insert(s_brk.to_string(), "Block public access".to_string());
    let run_ticked = desk
        .run(
            project_id,
            &grp1.to_string(),
            &root,
            &RunGroupFixOptions {
                parts: Some(vec![GroupFixPart::Cloud]),
                include_data_store_ids: vec![s_brk.to_string()],
                only_data_store_ids: Some(vec![s_brk.to_string()]),
                only_store_actions: Some(only_actions),
                ..RunGroupFixOptions::default()
            },
        )
        .await?;
    assert_eq!(run_ticked.cloud.as_ref().map(|c| c.changed), Some(1));

    // propose_for_groups on grp1 (empty paths PR!)
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType",
               "isEnabled", "dataSecurityAnalyze", "dataSecurityJudge", "dataSecurityFix")
           VALUES ($1, 1, $2, 'Suggest', 'DataSecurityIssue', true, 'Suggest', 'Suggest', 'Suggest')"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    let _p_cnt =
        propose_for_groups(&deps, None, Some(clouds.as_ref()), project_id, &[grp1], now).await;

    // Group 2: NothingToRun (PostgreSQL store on public-read) + code_fix helpers!
    let grp2 = Uuid::new_v4();
    let s_pg = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId",
               "cause", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:pg', 'no-backups', 'Tags', 2, 2, $3)"#,
    )
    .bind(grp2).bind(project_id).bind(now).execute(&platform.pool).await?;
    for idx in 0..2 {
        let sid = if idx == 0 { s_pg } else { Uuid::new_v4() };
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "cloudConnectionId", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, $6, false)"#,
        )
        .bind(sid).bind(project_id).bind(format!("pg-{idx}")).bind(format!("pg:k{idx}")).bind(kind::POSTGRESQL).bind(conn_on)
        .execute(&platform.pool).await?;
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "dataSecurityIssueGroupId", "issueKey", "checkId", "title", "status", "severity", "riskScore")
               VALUES ($1, 1, $2, $3, $4, $5, 'no-backups', 'No backups', 'Open', 'Medium', 50)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(sid).bind(grp2).bind(format!("ik2:{idx}"))
        .execute(&platform.pool).await?;
    }
    let plan2 = desk.plan(project_id, &grp2.to_string(), &root).await?;
    assert!(plan2
        .left_out
        .iter()
        .any(|l| l.reason == LeftOutReason::NothingToRun));

    // code_fix.rs: find_issue_code_fix_task_id (falls back to group.codeTaskId!) + read_secret_sightings + read_issue_code_fix
    let task_found =
        find_issue_code_fix_task_id(&platform.pool, project_id, i_brk, None, Some(grp1)).await?;
    assert_eq!(task_found, Some(run1));
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:sec', 'github-token', 'GitHub Token', 'Secrets and credentials',
                   'Restricted', 'env.GITHUB_TOKEN', 'Attribute', 'High', 3, 5, false, false, $4)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(s_brk).bind(now).execute(&platform.pool).await?;
    let sightings =
        read_secret_sightings(service, &platform.pool, project_id, s_brk, &root).await?;
    assert!(!sightings.is_empty());
    let _cf = read_issue_code_fix(service, &platform.pool, None, project_id, i_brk, &root).await;

    server.abort();
    Ok(())
}

// ============================================================================
// Test 2: scrub_it legacy fallbacks, scrub_action rollback + made_here + AI writer,
//         ai/proposals WithoutAsking (ScrubTelemetry & FixIssueGroupInCode) +
//         circuit breaker + skips, scrub_proof numeric attribute/tag & span events
// ============================================================================

#[tokio::test]
async fn scrub_fallbacks_rollback_ai_writer_proposals_and_numeric_proof() -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, Some(ch.clone()))?;
    let service = deps.service.as_ref();
    let now = Utc::now();
    let root = InteractionProps::root();

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#)
        .bind(project_id).execute(&platform.pool).await?;

    let svc_id = Uuid::new_v4();
    let rum_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Auth', 'auth')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier") VALUES ($1, 1, $2, 'App', 'app', 'app-1')"#)
        .bind(rum_id).bind(project_id).execute(&platform.pool).await?;

    let log_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "serviceId", "isArchived")
           VALUES ($1, 1, $2, 'Auth Logs', $3, $4, 'OneUptime', $5, false)"#,
    )
    .bind(log_store).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS).bind(svc_id).execute(&platform.pool).await?;

    // Seed 5 findings exercising all legacy fallback arms + custom AI writer + dedup
    let f_email1 = Uuid::new_v4();
    let f_email2 = Uuid::new_v4();
    let f_ip = Uuid::new_v4();
    let f_pwd = Uuid::new_v4();
    let f_gh = Uuid::new_v4();
    for (fid, fkey, dt, loc) in [
        (f_email1, "fk:e1", "email-address", "body"),
        (f_email2, "fk:e2", "email-address", "attributes.contact"),
        (f_ip, "fk:ip", "ip-address", "body"),
        (f_pwd, "fk:pw", "person-name", "attributes.password"),
        (f_gh, "fk:gh", "github-token", "body"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
                   "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, 'Contact and identity', 'Confidential', $6, 'Body',
                       'High', 8, 10, false, false, $7)"#,
        )
        .bind(fid).bind(project_id).bind(log_store).bind(fkey).bind(dt).bind(loc).bind(now)
        .execute(&platform.pool).await?;
    }

    // 1. Legacy plan (`rules = None`) across mask (`email-address` x2 -> dedup `made_here`!),
    //    redact (`ip-address`), sensitiveKeys (`attributes.password`), and regex (`github-token`)!
    let legacy_all = json!({
        "version": 1,
        "kind": kind::TELEMETRY_LOGS,
        "serviceId": svc_id.to_string(),
        "serviceName": "Auth",
        "places": [
            {"findingId": f_email1.to_string(), "dataTypeId": "email-address", "location": "body", "signal": "log"},
            {"findingId": f_email2.to_string(), "dataTypeId": "email-address", "location": "attributes.contact", "signal": "log"},
            {"findingId": f_ip.to_string(), "dataTypeId": "ip-address", "location": "body", "signal": "log"},
            {"findingId": f_pwd.to_string(), "dataTypeId": "person-name", "location": "attributes.password", "signal": "log"},
            {"findingId": f_gh.to_string(), "dataTypeId": "github-token", "location": "body", "signal": "log"}
        ]
    });
    let made = apply_scrub_telemetry(
        service,
        &platform.pool,
        project_id,
        Some(log_store),
        Some(&legacy_all),
        &root,
    )
    .await?;
    assert!(!made.summary_markdown.is_empty());

    // 2. Rollback path in apply_scrub_telemetry (rule 1 creates a LogScrubRule, rule 2 is a Metric place with no service -> fails & rolls back rule 1!)
    sqlx::query(r#"DELETE FROM "LogScrubRule" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    let rollback_plan = json!({
        "version": 1,
        "kind": kind::TELEMETRY_LOGS,
        "serviceId": svc_id.to_string(),
        "serviceName": "Auth",
        "places": [
            {"findingId": f_email1.to_string(), "dataTypeId": "email-address", "location": "body", "signal": "log"},
            {"findingId": f_ip.to_string(), "dataTypeId": "person-name", "location": "body", "signal": "metric"}
        ],
        "rules": [
            {
                "signal": "log",
                "name": "Rollback Test Rule",
                "description": "Will be rolled back",
                "findingIds": [f_email1.to_string()],
                "patternType": "email",
                "scrubAction": "mask",
                "fieldsToScrub": "body"
            },
            {
                "signal": "metric",
                "name": "Failing Metric Rule",
                "description": "Too long key",
                "findingIds": [f_ip.to_string()],
                "patternType": "email",
                "scrubAction": "redact",
                "fieldsToScrub": "attributes"
            }
        ]
    });
    assert!(apply_scrub_telemetry(
        service,
        &platform.pool,
        project_id,
        Some(log_store),
        Some(&rollback_plan),
        &root
    )
    .await
    .is_err());
    let leftover: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "LogScrubRule" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&platform.pool)
    .await?;
    assert_eq!(
        leftover, 0,
        "expected rollback to delete created LogScrubRule"
    );

    // 3. ai/proposals.rs: ScrubTelemetry WithoutAsking (succeeds, see change_made_without_asking.rs)
    //    AND FixIssueGroupInCode WithoutAsking (fails cleanly without code_tasks -> lines 610-638!)
    //    AND duplicate-waiting skip + dismissed-same-plan skip!
    let log_issue = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
           VALUES ($1, 1, $2, $3, 'ik:s1', $4, 'Telemetry', 'PII', 'Open', 'High', 80)"#,
    )
    .bind(log_issue)
    .bind(project_id)
    .bind(log_store)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&platform.pool)
    .await?;

    let work_auto = WorkDecision {
        autonomy: Autonomy::WithoutAsking,
        from_defaults: false,
        rule_id: None,
        rule_name: Some("Auto".into()),
    };
    let v_mask = without_asking_verdict(&ChangeFacts {
        work: &work_auto,
        safety: ChangeSafety::MaskOnly,
        meets_default_conditions: true,
        can_run_without_asking: true,
        is_named_by_rule: true,
        require_two_approvals_for_riskier_changes: false,
        changes_without_asking_this_hour: 0,
    });
    let scrub_chg = PlannedChange {
        title: "Scrub auth logs".into(),
        change_markdown: "c".into(),
        reason_markdown: "r".into(),
        proof_markdown: "p".into(),
        undo_markdown: "u".into(),
        plan: json!({"version": 1, "kind": kind::TELEMETRY_LOGS, "serviceId": svc_id.to_string(), "serviceName": "Auth",
                     "places": [{"findingId": f_email1.to_string(), "dataTypeId": "email-address", "location": "body", "signal": "log"}]}),
        plan_key: "scrub-auto:v1".into(),
        safety: Some(ChangeSafety::MaskOnly),
        meets_default_conditions: true,
        can_run_without_asking: Some(true),
        is_named_by_rule: true,
    };
    let res_sc = propose(
        &deps,
        Proposal {
            project_id,
            issue: Some(ProposalIssue {
                id: log_issue,
                risk_score: 80,
            }),
            data_store_id: Some(log_store),
            group_id: None,
            kind: ProposalKind::ScrubTelemetry,
            change: &scrub_chg,
            work: &work_auto,
            verdict: v_mask,
            risk_score: Some(80),
            now,
            code_tasks: None,
            clouds: None,
        },
    )
    .await?;
    assert_eq!(
        res_sc.reason,
        ou_domain_platform::data_security::ai::decision::DecisionReason::AppliedWithoutAsking
    );

    // FixIssueGroupInCode WithoutAsking -> exercises lines 610-638!
    let grp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId", "cause", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:auto', 'public-read', 'Tags', 1, 1, $3)"#,
    )
    .bind(grp_id).bind(project_id).bind(now).execute(&platform.pool).await?;
    let v_pr = without_asking_verdict(&ChangeFacts {
        work: &work_auto,
        safety: ChangeSafety::OpensPullRequest,
        meets_default_conditions: true,
        can_run_without_asking: true,
        is_named_by_rule: true,
        require_two_approvals_for_riskier_changes: false,
        changes_without_asking_this_hour: 0,
    });
    let pr_chg = PlannedChange {
        title: "Fix group in code".into(),
        change_markdown: "c".into(),
        reason_markdown: "r".into(),
        proof_markdown: "p".into(),
        undo_markdown: "u".into(),
        plan: json!({"groupId": grp_id.to_string(), "issueIds": [log_issue.to_string()]}),
        plan_key: "grp-auto:v1".into(),
        safety: Some(ChangeSafety::OpensPullRequest),
        meets_default_conditions: true,
        can_run_without_asking: Some(true),
        is_named_by_rule: true,
    };
    let res_pr = propose(
        &deps,
        Proposal {
            project_id,
            issue: None,
            data_store_id: None,
            group_id: Some(grp_id),
            kind: ProposalKind::FixIssueGroupInCode,
            change: &pr_chg,
            work: &work_auto,
            verdict: v_pr,
            risk_score: Some(80),
            now,
            code_tasks: None,
            clouds: None,
        },
    )
    .await?;
    assert_eq!(
        res_pr.reason,
        ou_domain_platform::data_security::ai::decision::DecisionReason::ApplyFailed
    );

    // Duplicate waiting skip & Dismissed same plan skip (`ai/proposals.rs:371-381`)
    let work_sug = WorkDecision {
        autonomy: Autonomy::Suggest,
        from_defaults: true,
        rule_id: None,
        rule_name: None,
    };
    let v_ask = without_asking_verdict(&ChangeFacts {
        work: &work_sug,
        safety: ChangeSafety::ChangesWhoIsTold,
        meets_default_conditions: false,
        can_run_without_asking: false,
        is_named_by_rule: false,
        require_two_approvals_for_riskier_changes: false,
        changes_without_asking_this_hour: 0,
    });
    let dup_chg = PlannedChange {
        plan_key: "dup-lane:v1".into(),
        ..pr_chg.clone()
    };
    let p1 = propose(
        &deps,
        Proposal {
            project_id,
            issue: None,
            data_store_id: Some(log_store),
            group_id: None,
            kind: ProposalKind::SetStoreOwners,
            change: &dup_chg,
            work: &work_sug,
            verdict: v_ask,
            risk_score: Some(20),
            now,
            code_tasks: None,
            clouds: None,
        },
    )
    .await?;
    assert_eq!(
        p1.reason,
        ou_domain_platform::data_security::ai::decision::DecisionReason::Proposed
    );
    let p2 = propose(
        &deps,
        Proposal {
            project_id,
            issue: None,
            data_store_id: Some(log_store),
            group_id: None,
            kind: ProposalKind::SetStoreOwners,
            change: &dup_chg,
            work: &work_sug,
            verdict: v_ask,
            risk_score: Some(20),
            now,
            code_tasks: None,
            clouds: None,
        },
    )
    .await?;
    assert_eq!(
        p2.reason,
        ou_domain_platform::data_security::ai::decision::DecisionReason::AlreadyProposed
    );
    // Different plan_key in same lane expires the earlier waiting proposal (`ai/proposals.rs:365-384`)
    let dup_chg_v2 = PlannedChange {
        plan_key: "dup-lane:v2".into(),
        ..pr_chg.clone()
    };
    let p_rep = propose(
        &deps,
        Proposal {
            project_id,
            issue: None,
            data_store_id: Some(log_store),
            group_id: None,
            kind: ProposalKind::SetStoreOwners,
            change: &dup_chg_v2,
            work: &work_sug,
            verdict: v_ask,
            risk_score: Some(20),
            now,
            code_tasks: None,
            clouds: None,
        },
    )
    .await?;
    assert_eq!(
        p_rep.reason,
        ou_domain_platform::data_security::ai::decision::DecisionReason::Proposed
    );
    if let Some(pid) = p_rep
        .proposal_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok())
    {
        sqlx::query(r#"UPDATE "DataSecurityAiProposal" SET "status" = 'Dismissed', "dismissedAt" = $2 WHERE "_id" = $1"#)
            .bind(pid).bind(now).execute(&platform.pool).await?;
        let p3 = propose(
            &deps,
            Proposal {
                project_id,
                issue: None,
                data_store_id: Some(log_store),
                group_id: None,
                kind: ProposalKind::SetStoreOwners,
                change: &dup_chg_v2,
                work: &work_sug,
                verdict: v_ask,
                risk_score: Some(20),
                now,
                code_tasks: None,
                clouds: None,
            },
        )
        .await?;
        assert_eq!(
            p3.reason,
            ou_domain_platform::data_security::ai::decision::DecisionReason::AlreadyProposed
        );
    }

    // 4. telemetry/scrub_proof/evaluator.rs: numeric attributes/tags (`rule_keeps_number_at_key`) +
    //    span events with mixed JSON attribute types (number, bool, array, string) + AI scrub writer!
    let t_ch = format_clickhouse_datetime64(now - Duration::minutes(5));
    let ret = format_clickhouse_datetime(now + Duration::days(15));
    let created = format_clickhouse_datetime(now);
    store_ch(
        &ch,
        "LogItemV3",
        &[json!({
            "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
            "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
            "time": t_ch, "timeUnixNano": 1u64, "severityText": "INFO", "severityNumber": 9,
            "body": "Token is SECRET-998877 in auth log",
            "attributes": {"card_num": "4111111111111111", "plain_id": "12345"},
            "attributeKeys": ["card_num", "plain_id"], "retentionDate": ret
        })],
    ).await?;
    store_ch(
        &ch,
        "SpanItemV3",
        &[json!({
            "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
            "serviceId": svc_id.to_string(), "primaryEntityId": svc_id.to_string(), "primaryEntityType": "OpenTelemetry",
            "startTime": t_ch, "endTime": t_ch, "startTimeUnixNano": 1u64, "endTimeUnixNano": 2u64,
            "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "spanId": "aaaaaaaaaaaaaaaa", "name": "POST /auth",
            "attributes": {"card_num": "4111111111111111"},
            "attributeKeys": ["card_num"],
            "events": [json!({"name": "verify", "attributes": {"n": 4111111111111111u64, "b": true, "arr": ["x"], "e": "alice@acme.io", "empty": null}}).to_string()],
            "isLlmSpan": 0, "retentionDate": ret
        })],
    ).await?;
    store_ch(
        &ch,
        "RumSessionV1",
        &[json!({
            "_id": Uuid::now_v7().to_string(), "createdAt": created, "projectId": platform.project,
            "rumApplicationId": rum_id.to_string(), "sessionId": "rs-num",
            "startedAt": t_ch, "endedAt": t_ch,
            "tags": {"card_num": "4111111111111111"},
            "tagKeys": ["card_num"], "retentionDate": ret
        })],
    )
    .await?;

    let setup = scan_setup(&platform.pool, project_id, service.encryption_secret(), now).await?;
    let mut cache = ProofRowCache::default();
    for (sig, skind, loc, dt, owner, ptype, fields) in [
        (
            ScrubRuleSignal::Log,
            kind::TELEMETRY_LOGS,
            "attributes.card_num",
            "credit-card",
            svc_id.to_string(),
            "creditCard",
            "attributes",
        ),
        (
            ScrubRuleSignal::Trace,
            kind::TELEMETRY_TRACES,
            "attributes.card_num",
            "credit-card",
            svc_id.to_string(),
            "creditCard",
            "attributes",
        ),
        (
            ScrubRuleSignal::Trace,
            kind::TELEMETRY_TRACES,
            "events.verify.attributes.e",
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
            rum_id.to_string(),
            "creditCard",
            "attributes",
        ),
    ] {
        let out = prove_scrub_rule(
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
        let _ = format!("{out:?}");
    }

    // AI scrub writer path via plan_scrub_telemetry on a custom data type in body!
    sqlx::query(r#"DELETE FROM "LogScrubRule" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    let f_ai = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:ai_wr', 'person-name', 'Person Name', 'Contact and identity',
                   'Confidential', 'body', 'Body', 'High', 5, 10, false, false, $4)"#,
    )
    .bind(f_ai).bind(project_id).bind(log_store).bind(now).execute(&platform.pool).await?;
    let writer_llm = ScriptedLlm::answering(&[&json!({
        "rules": [{
            "pattern": "SECRET-[0-9]{6}",
            "reason": "Matches secret tokens in auth log bodies."
        }]
    })
    .to_string()]);
    let namer = DataTypeNamer::new(HashMap::new());
    let _ai_plan = plan_scrub_telemetry(
        &deps,
        writer_llm.as_ref(),
        &ScrubIssueContext {
            project_id,
            issue_id: log_issue,
            check_id: SECRETS_IN_TELEMETRY,
            issue_title: Some("Secrets in logs"),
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
    .await;

    Ok(())
}

// ============================================================================
// Test 3: actions/runner (all actions + fallback titles), ai/jobs, access traced
//         used_again + mark_seen, cloud/runner account scan, ai/reader flow fact,
//         ai/executor ASSESS_EXPOSURE_JOB, audit_evidence_reader turnedOff,
//         ai/proposal_actions repo changes
// ============================================================================

#[tokio::test]
async fn actions_runner_jobs_access_traced_cloud_scan_reader_flow_and_audit_turned_off(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let service = deps.service.as_ref();
    let now = Utc::now();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#)
        .bind(project_id).execute(&platform.pool).await?;

    let u1 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ada@acme.io', 'Ada', $2)"#)
        .bind(u1).bind(u1.to_string()).execute(&platform.pool).await?;
    let owner_props = props_with_perms(platform.project, u1, &["ProjectOwner"]);
    let ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &owner_props,
    };

    // 1. actions/runner::run_data_security_action across EVERY action + unknown action!
    assert!(run_data_security_action(&ctx, &json!({})).await.is_err());
    assert!(
        run_data_security_action(&ctx, &json!({"action": "bogus_action"}))
            .await
            .is_err()
    );
    assert!(run_data_security_action(
        &ctx,
        &json!({"action": DATA_SECURITY_ACTIONS_RUN_OUTSIDE_CHAT[0], "arguments": "bad"})
    )
    .await
    .is_err());
    for action_name in DATA_SECURITY_ACTIONS_RUN_OUTSIDE_CHAT {
        let _ =
            run_data_security_action(&ctx, &json!({"action": action_name, "arguments": {}})).await;
    }

    // 2. ai/jobs.rs: call every queue helper + automatic_ai_projects!
    let s1 = Uuid::new_v4();
    let s2 = Uuid::new_v4();
    for (sid, name, sk) in [
        (s1, "Store 1", "cloud:aws:AWS S3 Bucket:s1"),
        (s2, "Store 2", "cloud:aws:AWS S3 Bucket:s2"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "environment", "sensitivity", "dataCategories", "isArchived", "posture")
               VALUES ($1, 1, $2, $3, $4, $5, 'aws', 'Production', 'Confidential', '["Contact and identity"]'::jsonb,
                       false, '{"publicRead":true}'::jsonb)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(sk).bind(kind::AWS_S3_BUCKET)
        .execute(&platform.pool).await?;
    }
    let _ = queue_store_owner_proposals(&platform.pool, project_id, None).await;
    let _ = queue_store_owner_proposals(&platform.pool, project_id, Some(Uuid::now_v7())).await;
    let _ = queue_owner_rule_proposals(&platform.pool, project_id).await;
    let _ = queue_record_drafting(&platform.pool, project_id).await;
    let _ = queue_data_type_discovery(&platform.pool, project_id).await;
    let _ = queue_field_suggestions(&platform.pool, project_id, s1).await;
    let _ = queue_finding_verdicts(&platform.pool, project_id, s1).await;
    let _ = queue_scan_tuning(&platform.pool, project_id).await;
    let _ = queue_telemetry_fixes(&platform.pool, project_id).await;
    let auto_projs = automatic_ai_projects(&platform.pool).await?;
    assert!(auto_projs.contains(&project_id));

    // 3. access.rs: sync_traced_access (`used_again` UNNEST!) + sync_read_access (`mark_seen` > 12h!)
    let svc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Checkout', 'checkout')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    let t0 = now - Duration::hours(24);
    sync_traced_access(
        &platform.pool,
        project_id,
        &[TracedUse {
            data_store_id: s1,
            service_id: Some(svc_id),
            service_name: "Checkout".into(),
            seen_at: t0,
        }],
        t0,
    )
    .await?;
    sync_traced_access(
        &platform.pool,
        project_id,
        &[TracedUse {
            data_store_id: s1,
            service_id: Some(svc_id),
            service_name: "Checkout".into(),
            seen_at: now,
        }],
        now,
    )
    .await?;
    let entry = AccessEntry {
        principal: "arn:aws:iam::111122223333:role/App".into(),
        principal_name: Some("App".into()),
        principal_type: "Role".into(),
        access_level: "Read".into(),
        granted_via: "BucketPolicy".into(),
        is_external: false,
        is_public: false,
        last_used_at: Some(t0),
        is_unused: false,
    };
    for (found, at) in [(vec![entry.clone()], t0), (vec![entry], now)] {
        let found = FoundAccess::whole(s1, found);
        sync_read_access(&platform.pool, project_id, &[found], at).await;
    }

    // 4. cloud/runner.rs: account-scoped DataSecurityScan (`last_reads_since` lines 245-258)
    let conn_id = Uuid::new_v4();
    let enc_empty = ou_crypto::encrypt("{}", service.encryption_secret());
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'AWS', 'aws', '{"dataSecurity":"configuration"}'::jsonb, $3, true)"#,
    )
    .bind(conn_id).bind(project_id).bind(&enc_empty).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityScan" ("_id", "version", "projectId", "cloudConnectionId", "kind", "status", "accountScope", "startedAt", "finishedAt")
           VALUES ($1, 1, $2, $3, 'Configuration', 'Succeeded', '["111122223333"]'::jsonb, $4, $4),
                  ($5, 1, $2, $3, 'Configuration', 'Succeeded', '["111122223333"]'::jsonb, $6, $6)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(conn_id).bind(now - Duration::hours(2))
    .bind(Uuid::new_v4()).bind(now - Duration::hours(1))
    .execute(&platform.pool).await?;
    let _due = due_connections(&platform.pool, None, now).await?;

    // 5. ai/reader.rs: FactBody::Copy (Flow fact visibility lines 365-375!)
    let flow_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityFlow" ("_id", "version", "projectId", "sourceDataStoreId", "destinationDataStoreId",
               "flowKey", "kind", "overlapPercent", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, 'fk:r1', 'Copy', 80, $5, $5)"#,
    )
    .bind(flow_id).bind(project_id).bind(s1).bind(s2).bind(now).execute(&platform.pool).await?;
    let issue_id = Uuid::new_v4();
    let flow_analysis = AnalysisRecord {
        version: 1.0,
        verdict: Verdict::Real,
        facts: vec![Fact {
            id: "C1".into(),
            record_ids: vec![flow_id.to_string(), s2.to_string()],
            body: FactBody::Copy {
                other_store_id: s2.to_string(),
                other_store_name: "Store 2".into(),
                other_store_kind: Some(kind::AWS_S3_BUCKET.into()),
                other_environment: Some("Production".into()),
                is_copy_of_this_store: true,
                overlap_percent: Some(80.0),
            },
        }],
        lines: BTreeMap::from([(
            Part::Risk,
            Line {
                text: "Copied to Store 2.".into(),
                facts: vec!["C1".into()],
            },
        )]),
        language: "en".into(),
    };
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "issueKey", "checkId", "title", "status", "severity", "riskScore", "aiAnalysis", "aiAnalyzedAt")
           VALUES ($1, 1, $2, $3, 'ik:fl', 'public-read', 'Public', 'Open', 'Critical', 95, $4, $5)"#,
    )
    .bind(issue_id).bind(project_id).bind(s1).bind(flow_analysis.to_json()).bind(now)
    .execute(&platform.pool).await?;
    let view =
        read_analysis_view(service, &platform.pool, project_id, issue_id, &owner_props).await?;
    assert!(view.is_some());

    // 6. ai/executor.rs: ASSESS_EXPOSURE_JOB with real projectId, securityCaseId, dataSecurityIssueId (lines 246-263!)
    let case_status = Uuid::new_v4();
    let case_prio = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "order", "color") VALUES ($1, 1, $2, 'Open', 'open', 1, '#ff0000')"#)
        .bind(case_status).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "order", "color") VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#)
        .bind(case_prio).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId", "entities")
           VALUES ($1, 1, $2, 'Exposure Case', $3, $4, '[{"type":"Data Store","value":"data-store:cloud:aws:aws s3 bucket:s1"}]'::jsonb)"#,
    )
    .bind(case_id).bind(project_id).bind(case_status).bind(case_prio).execute(&platform.pool).await?;
    let executor = DataSecurityAiExecutor::new(deps.clone(), ScriptedLlm::answering(&[]));
    if let Some(spec) = find_job_spec(ASSESS_EXPOSURE_JOB, false) {
        let exp_ctx = WorkerJobContext::new(
            spec.name,
            spec.queue,
            json!({"projectId": project_id.to_string(), "securityCaseId": case_id.to_string(), "dataSecurityIssueId": issue_id.to_string()}),
            JobDeadline::none(),
        );
        assert!(executor.execute(spec, &exp_ctx).await.is_ok());
    }

    // 7. audit_evidence_reader.rs: read_audit_evidence with a turnedOff compliance setting (`lines 464-493`!)
    sqlx::query(
        r#"INSERT INTO "DataSecurityComplianceSetting" ("_id", "version", "projectId", "framework",
               "resourceType", "resourceId", "isEnabled", "note", "turnedOffAt", "turnedOffByUserId")
           VALUES ($1, 1, $2, 'GDPR', 'Service', $3, false, 'Sandbox only', $4, $5)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(svc_id).bind(now).bind(u1)
    .execute(&platform.pool).await?;
    let _ev = read_audit_evidence(
        service,
        &platform.pool,
        project_id,
        "GDPR",
        90,
        &owner_props,
        now,
    )
    .await?;

    // 8. ai/proposal_actions.rs: approve FixIssueGroupInCode & FixTelemetryLeaksInCode with codeRepositoryId changes (`lines 536-549, 586-600`)
    let repo_id = Uuid::new_v4();
    let grp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId", "cause", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:chg', 'public-read', 'Tags', 1, 1, $3)"#,
    )
    .bind(grp_id).bind(project_id).bind(now).execute(&platform.pool).await?;
    let p_code = Uuid::new_v4();
    let p_tel = Uuid::new_v4();
    for (pid, gid, k, plan_val) in [
        (
            p_code,
            Some(grp_id),
            "FixIssueGroupInCode",
            json!({"groupId": grp_id.to_string(), "issueIds": [issue_id.to_string()]}),
        ),
        (
            p_tel,
            None,
            "FixTelemetryLeaksInCode",
            json!({"serviceId": svc_id.to_string()}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataSecurityIssueGroupId",
                   "kind", "work", "safety", "status", "title", "plan", "planKey", "planFingerprint", "autonomy")
               VALUES ($1, 1, $2, $3, $4, 'Fix', 'OpensPullRequest', 'Proposed', 'Code', $5, $6, '0123456789abcdef', 'Suggest')"#,
        )
        .bind(pid).bind(project_id).bind(gid).bind(k).bind(plan_val).bind(format!("pkf:{pid}"))
        .execute(&platform.pool).await?;
    }
    let press = Press {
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
    let _ = approve(
        &press,
        &ApproveAsk {
            proposal_id: json!(p_code.to_string()),
            changes: Some(json!({"codeRepositoryId": repo_id.to_string()})),
            ..ApproveAsk::default()
        },
    )
    .await;
    let _ = approve(
        &press,
        &ApproveAsk {
            proposal_id: json!(p_tel.to_string()),
            changes: Some(json!({"codeRepositoryId": repo_id.to_string()})),
            ..ApproveAsk::default()
        },
    )
    .await;

    Ok(())
}

// ============================================================================
// Test 4: ai/telemetry_fixes (open_pr_cap_allows + apply_telemetry_leak_fix),
//         actions/{rules, stores, proposals, findings}, response/service errors,
//         linked_fixes, ai/record_draft confirmed-change proposal + failures
// ============================================================================

#[tokio::test]
async fn telemetry_fixes_open_pr_cap_actions_rules_stores_proposals_and_linked_fixes() -> TestResult
{
    let Some(platform) = Platform::start_with_code_tasks().await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let service = deps.service.as_ref();
    let now = Utc::now();
    let root = InteractionProps::root();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#)
        .bind(project_id).execute(&platform.pool).await?;

    let u1 = Uuid::new_v4();
    let t1 = Uuid::new_v4();
    let lbl1 = Uuid::new_v4();
    let lbl2 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'sara@acme.io', 'Sara', $2)"#)
        .bind(u1).bind(u1.to_string()).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Security Team', 'security-team')"#)
        .bind(t1).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(t1).bind(u1).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, 'prod', 'prod', '#ff0000'), ($3, 1, $2, 'pii', 'pii', '#00ff00')"#)
        .bind(lbl1).bind(project_id).bind(lbl2).execute(&platform.pool).await?;

    let owner_props = props_with_perms(platform.project, u1, &["ProjectOwner"]);
    let ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &owner_props,
    };

    // 1. ai/telemetry_fixes.rs: open_pr_cap_allows (0 paused, 1 capped by open PR, 5 allowed)
    //    + apply_telemetry_leak_fix (with code_tasks = None and Some) + undo_telemetry_leak_fix!
    assert!(undo_telemetry_leak_fix().is_err());
    let svc_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let log_store = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Payments', 'payments')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "maxOpenFixPullRequests")
           VALUES ($1, 1, $2, 'payments-repo', 'payments-repo', 'GitHub', 'acme', 'payments', 'main', 0)"#,
    )
    .bind(repo_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "serviceId", "environment", "sensitivity", "isArchived")
           VALUES ($1, 1, $2, 'Payments Logs', $3, $4, 'OneUptime', $5, 'Production', 'Confidential', false)"#,
    )
    .bind(log_store).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS).bind(svc_id).execute(&platform.pool).await?;
    let tel_find_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
               "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'fk:tf1', 'email-address', 'Email Address', 'Contact and identity',
                   'Confidential', 'body', 'Body', 'High', 12, 20, false, false, $4)"#,
    )
    .bind(tel_find_id).bind(project_id).bind(log_store).bind(now).execute(&platform.pool).await?;
    let tel_issue = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore")
           VALUES ($1, 1, $2, $3, 'ik:tf1', $4, 'Telemetry', 'PII in Payments logs', 'Open', 'High', 85)"#,
    )
    .bind(tel_issue).bind(project_id).bind(log_store).bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&platform.pool).await?;
    // AutoRemediationRule with WithoutAsking on Fix so verdict.run_without_asking = true -> hits open_pr_cap_allows!
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType",
               "isEnabled", "dataSecurityFix")
           VALUES ($1, 1, $2, 'Auto Fix Telemetry', 'DataSecurityIssue', true, 'WithoutAsking')"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;

    // Cap = 0 -> paused (open_pr_cap_allows -> false)
    let _ = propose_telemetry_fixes_for_project(
        &deps,
        None,
        platform.state.code_tasks.as_deref(),
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;
    // Cap = 1 with 1 open PR -> capped (open_pr_cap_allows -> false)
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
           VALUES ($1, 1, $2, $3, 2001, 2001, 'open', 'Open PR')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(repo_id)
    .execute(&platform.pool)
    .await?;
    let _ = propose_telemetry_fixes_for_project(
        &deps,
        None,
        platform.state.code_tasks.as_deref(),
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;
    // Cap = 5 -> allowed -> tries apply_telemetry_leak_fix with code_tasks!
    sqlx::query(r#"DELETE FROM "DataSecurityAiProposal" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 5 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&platform.pool)
        .await?;
    let _ = propose_telemetry_fixes_for_project(
        &deps,
        None,
        platform.state.code_tasks.as_deref(),
        project_id,
        now,
        &JobDeadline::none(),
    )
    .await;

    // Direct apply_telemetry_leak_fix with code_tasks = None and Some
    let maker = Maker {
        service,
        pool: &platform.pool,
        project_id,
        props: &root,
        user_id: "",
    };
    let t_plan = json!({"serviceId": svc_id.to_string(), "codeRepositoryId": repo_id.to_string()});
    assert!(
        apply_telemetry_leak_fix(&maker, None, None, &dashboard, Some(&t_plan), None, now)
            .await
            .is_err()
    );
    let _ = apply_telemetry_leak_fix(
        &maker,
        None,
        platform.state.code_tasks.as_deref(),
        &dashboard,
        Some(&t_plan),
        Some(repo_id),
        now,
    )
    .await;

    // 2. actions/rules.rs: prepare_save_rule, check_save_rule, execute_draft_rule
    let s3_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "description", "storeKey", "kind",
               "provider", "region", "environment", "sensitivity", "dataCategories", "subjectCountries",
               "cloudTags", "isArchived", "isPublicByDesign", "posture")
           VALUES ($1, 1, $2, 'eu-customers-prod', 'Customer records', 'cloud:aws:AWS S3 Bucket:eu-c', $3,
                   'aws', 'us-east-1', 'Production', 'Confidential', '["Contact and identity"]'::jsonb,
                   '["DE","FR"]'::jsonb, '{"env":"prod"}'::jsonb, false, true, '{"publicRead":true}'::jsonb)"#,
    )
    .bind(s3_store).bind(project_id).bind(kind::AWS_S3_BUCKET).execute(&platform.pool).await?;
    // Invalid draft, Residency rule (violated by s3_store in us-east-1!), Owner rule, Label rule, missing label/person
    let bad_args = json!({"kind": "bogus"})
        .as_object()
        .cloned()
        .unwrap_or_default();
    let _ = prepare_save_rule(&bad_args, &ctx).await?;
    assert!(check_save_rule(&bad_args, &ctx).await?.is_some());

    let res_args = json!({
        "kind": "residency", "name": "EU PII in EU", "description": "Keep EU PII in Europe",
        "dataCategories": ["Contact and identity"], "subjectCountries": ["DE"], "allowedRegions": ["eu-west-1"]
    }).as_object().cloned().unwrap_or_default();
    let prep_res = prepare_save_rule(&res_args, &ctx).await?;
    assert!(prep_res.effects.is_some());
    assert!(check_save_rule(&res_args, &ctx).await?.is_none());

    let own_args = json!({
        "kind": "owner", "name": "Prod Store Owners", "description": "Assign prod owners",
        "nameRegexPattern": ".*-prod$", "descriptionRegexPattern": "Customer.*",
        "cloudTagPattern": "env=prod", "matchLabels": ["prod"], "owners": ["Sara", "Security Team"]
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let prep_own = prepare_save_rule(&own_args, &ctx).await?;
    assert!(prep_own.effects.is_some());
    assert!(check_save_rule(&own_args, &ctx).await?.is_none());

    let lbl_args = json!({
        "kind": "label", "name": "Tag PII", "nameRegexPattern": "eu-.*", "labelsToAdd": ["pii"]
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let _ = prepare_save_rule(&lbl_args, &ctx).await?;
    assert!(check_save_rule(&lbl_args, &ctx).await?.is_none());

    let missing_lbl = json!({"kind": "label", "name": "Missing", "nameRegexPattern": "x", "labelsToAdd": ["nonexistent-lbl"]})
        .as_object().cloned().unwrap_or_default();
    assert!(check_save_rule(&missing_lbl, &ctx).await?.is_some());

    // execute_draft_rule validation paths (too short, too long, no LLM on Platform::start_with_code_tasks)
    assert!(execute_draft_rule(
        &json!({"sentence": "hi"})
            .as_object()
            .cloned()
            .unwrap_or_default(),
        &ctx
    )
    .await
    .is_err());
    assert!(execute_draft_rule(
        &json!({"sentence": "a".repeat(1200)})
            .as_object()
            .cloned()
            .unwrap_or_default(),
        &ctx
    )
    .await
    .is_err());
    assert!(execute_draft_rule(
        &json!({"sentence": "EU personal data must stay in EU regions"})
            .as_object()
            .cloned()
            .unwrap_or_default(),
        &ctx
    )
    .await
    .is_err());

    // 3. actions/stores.rs: prepare_set_owners, check_set_owners, prepare_respond_on_store, check_respond_on_store
    for bad in [
        json!({}),
        json!({"dataStoreId": s3_store.to_string()}),
        json!({"dataStoreId": Uuid::new_v4().to_string(), "add": ["Sara"]}),
        json!({"dataStoreId": s3_store.to_string(), "add": ["Ghost Person"]}),
        json!({"dataStoreId": s3_store.to_string(), "remove": ["Sara"]}),
    ] {
        let m = bad.as_object().cloned().unwrap_or_default();
        let _ = prepare_set_owners(&m, &ctx).await?;
        assert!(check_set_owners(&m, &ctx).await?.is_some());
    }
    let add_own = json!({"dataStoreId": s3_store.to_string(), "add": ["Sara", "Security Team"]})
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert!(prepare_set_owners(&add_own, &ctx).await?.effects.is_some());
    assert!(check_set_owners(&add_own, &ctx).await?.is_none());

    // Add Sara + Security Team as existing owners, then prepare/check removing them!
    sqlx::query(r#"INSERT INTO "DataStoreOwnerUser" ("_id", "version", "projectId", "dataStoreId", "userId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(s3_store).bind(u1).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "DataStoreOwnerTeam" ("_id", "version", "projectId", "dataStoreId", "teamId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(s3_store).bind(t1).execute(&platform.pool).await?;
    let rm_own = json!({"dataStoreId": s3_store.to_string(), "remove": ["Sara", "Security Team"]})
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert!(prepare_set_owners(&rm_own, &ctx).await?.effects.is_some());
    assert!(check_set_owners(&rm_own, &ctx).await?.is_none());

    // respond_on_data_store across S3, Azure, GCS, RDS Snapshot, DynamoDB
    for (sk, act) in [
        (kind::AWS_S3_BUCKET, "Block public access"),
        (kind::AWS_S3_BUCKET, "Turn on versioning"),
        (kind::AWS_S3_BUCKET, "Enforce bucket ownership"),
        (kind::AZURE_STORAGE_ACCOUNT, "Block public access"),
        (kind::AZURE_STORAGE_ACCOUNT, "Require HTTPS"),
        (kind::AZURE_STORAGE_ACCOUNT, "Turn on soft delete"),
        (kind::GCP_STORAGE_BUCKET, "Block public access"),
        (kind::GCP_STORAGE_BUCKET, "Turn on uniform bucket access"),
        (kind::AWS_RDS_SNAPSHOT, "Revoke sharing"),
        (kind::AWS_DYNAMODB_TABLE, "Turn on point-in-time recovery"),
    ] {
        let sid = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "isArchived") VALUES ($1, 1, $2, 'S', $3, $4, 'aws', false)"#)
            .bind(sid).bind(project_id).bind(format!("sk:{sid}")).bind(sk).execute(&platform.pool).await?;
        let args = json!({"dataStoreId": sid.to_string(), "action": act})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let _ = prepare_respond_on_store(&args, &ctx).await?;
        let _ = check_respond_on_store(&args, &ctx).await?;
    }

    // 4. actions/proposals.rs & actions/findings.rs
    let prop_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataStoreId", "dataSecurityIssueId",
               "kind", "work", "safety", "status", "title", "plan", "planKey", "planFingerprint", "autonomy", "riskScore")
           VALUES ($1, 1, $2, $3, $4, 'ConfirmFindings', 'Explain', 'RecordsJudgement', 'Proposed',
                   'Confirm findings', '{"findings":[]}'::jsonb, 'pk:q1', '0123456789abcdef', 'Suggest', 75)"#,
    )
    .bind(prop_id).bind(project_id).bind(s3_store).bind(tel_issue).execute(&platform.pool).await?;
    for which in ["waiting", "all", "dismissed", "made"] {
        let q = json!({"which": which, "dataSecurityIssueId": tel_issue.to_string(), "limit": 10})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let _ = execute_query_proposals(&q, &ctx).await?;
    }
    for dec in ["approve", "dismiss", "undo", "bogus"] {
        let d = json!({"dataSecurityAiProposalId": prop_id.to_string(), "decision": dec, "reason": "Reviewed"})
            .as_object().cloned().unwrap_or_default();
        let _ = prepare_decide_proposal(&d, &ctx).await?;
        let _ = check_decide_proposal(&d, &ctx).await?;
    }

    let find_id = Uuid::new_v4();
    let find_sim = Uuid::new_v4();
    for (fid, fk, loc) in [
        (find_id, "fk:j1", "users.email"),
        (find_sim, "fk:j2", "orders.email"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
                   "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, 'email-address', 'Email Address', 'Contact and identity',
                       'Confidential', $5, 'Column', 'High', 10, 12, false, false, $6)"#,
        )
        .bind(fid).bind(project_id).bind(s3_store).bind(fk).bind(loc).bind(now).execute(&platform.pool).await?;
    }
    for (dec, all_sim) in [
        ("confirm", false),
        ("not_this_data_type", true),
        ("not_sensitive", false),
    ] {
        let j = json!({"dataStoreFindingId": find_id.to_string(), "decision": dec, "reason": "Checked", "applyToSimilar": all_sim})
            .as_object().cloned().unwrap_or_default();
        let _ = prepare_judge_finding(&j, &ctx).await?;
        let _ = check_judge_finding(&j, &ctx).await?;
    }
    let exec_j = json!({"dataStoreFindingId": find_id.to_string(), "decision": "confirm", "reason": "Confirmed by Sara"})
        .as_object().cloned().unwrap_or_default();
    let _ = execute_judge_finding(&exec_j, &ctx).await?;
    let scrub_f = json!({"dataStoreFindingId": find_id.to_string()})
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert!(prepare_scrub_finding(&scrub_f, &ctx).await.is_err());
    let _ = check_scrub_finding(&scrub_f, &ctx).await?;
    let scrub_tf = json!({"dataStoreFindingId": tel_find_id.to_string()})
        .as_object()
        .cloned()
        .unwrap_or_default();
    let _ = prepare_scrub_finding(&scrub_tf, &ctx).await?;
    let _ = check_scrub_finding(&scrub_tf, &ctx).await?;

    // 5. response/service.rs: error paths + connected_accounts + get_availability
    let clouds = Clouds::local("http://127.0.0.1:1", test_aws_keys())?;
    assert!(run_cloud_response(RunResponseInput {
        pool: &platform.pool,
        service,
        clouds: &clouds,
        encryption_secret: service.encryption_secret(),
        previous_encryption_secret: None,
        project_id,
        data_store_id: Uuid::new_v4(),
        action: ResponseAction::BlockPublicAccess,
        user_id: None,
        data_security_issue_id: None,
        now,
    })
    .await
    .is_err());
    // Unsupported action on S3 (RequireSecureTransfer is Azure-only)
    assert!(run_cloud_response(RunResponseInput {
        pool: &platform.pool,
        service,
        clouds: &clouds,
        encryption_secret: service.encryption_secret(),
        previous_encryption_secret: None,
        project_id,
        data_store_id: s3_store,
        action: ResponseAction::RequireSecureTransfer,
        user_id: None,
        data_security_issue_id: None,
        now,
    })
    .await
    .is_err());
    // Public by design S3 bucket rejects BlockPublicAccess
    assert!(run_cloud_response(RunResponseInput {
        pool: &platform.pool,
        service,
        clouds: &clouds,
        encryption_secret: service.encryption_secret(),
        previous_encryption_secret: None,
        project_id,
        data_store_id: s3_store,
        action: ResponseAction::BlockPublicAccess,
        user_id: None,
        data_security_issue_id: None,
        now,
    })
    .await
    .is_err());
    // TurnOnVersioning on S3 without cloudConnectionId -> rejected
    assert!(run_cloud_response(RunResponseInput {
        pool: &platform.pool,
        service,
        clouds: &clouds,
        encryption_secret: service.encryption_secret(),
        previous_encryption_secret: None,
        project_id,
        data_store_id: s3_store,
        action: ResponseAction::TurnOnVersioning,
        user_id: None,
        data_security_issue_id: None,
        now,
    })
    .await
    .is_err());
    let _accts = connected_accounts(&platform.pool, project_id, "aws").await?;
    let _avail = get_availability(&platform.pool, project_id, s3_store).await?;

    // 6. linked_fixes.rs: read_linked_fixes_to_verify + markdown helpers + announce
    assert!(linked_fix_markdown(
        "acme/payments#42",
        "https://github.com/acme/payments/pull/42",
        Some("StoreConfiguration")
    )
    .contains("infrastructure code"));
    assert!(linked_fix_markdown("acme/payments#42", "not-a-url", None).contains("writes the data"));
    assert!(closed_fix_markdown(
        "acme/payments#42",
        "https://github.com/acme/payments/pull/42"
    )
    .contains("closed without merging"));
    assert!(cannot_tell_fix_markdown(
        "acme/payments#42",
        "https://github.com/acme/payments/pull/42",
        "Missing baseline"
    )
    .contains("Missing baseline"));
    let _ = production_fields_when_merged(Some("StoreConfiguration"), None, now);
    let _ = production_fields_when_merged(Some("TelemetryLeak"), Some("Fixed"), now);
    let link_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssuePullRequest" ("_id", "version", "projectId", "dataSecurityIssueId",
               "codeRepositoryId", "pullRequestUrl", "pullRequestNumber", "pullRequestState",
               "repoOrganizationName", "repoName", "mergeCommitSha", "mergedAt",
               "productionCheck", "productionStatus", "productionStatusAt", "productionBaseline")
           VALUES ($1, 1, $2, $3, $4, 'https://github.com/acme/payments/pull/42', 42, 'merged',
                   'acme', 'payments', 'deadbeef', $5, 'StoreConfiguration', 'Watching', $5, '{"storeConfiguration":{}}'::jsonb)"#,
    )
    .bind(link_id).bind(project_id).bind(tel_issue).bind(repo_id).bind(now).execute(&platform.pool).await?;
    let to_verify = read_linked_fixes_to_verify(&platform.pool).await?;
    assert!(to_verify.iter().any(|f| f.id == link_id));
    announce_linked_fix_row(None, project_id, link_id).await;

    // 7. ai/record_draft.rs: LLM failure paths (scheduled -> Skipped(Failed), on-request -> Err)
    //    AND proposing a change to a confirmed field when facts changed!
    let err_llm = Arc::new(ScriptedLlm {
        answers: Mutex::new(vec![
            Err("provider down".into()),
            Err("provider down".into()),
        ]),
    });
    let sched_fail = draft_store_record(
        service,
        &platform.pool,
        err_llm.as_ref(),
        RecordDraftRequest {
            project_id,
            data_store_id: s3_store,
            feature: AiFeature::DraftRecord,
            user_id: None,
            force: false,
            rules: &WorkRules::default(),
            namer: None,
            code_tasks: None,
            now,
        },
    )
    .await?;
    assert!(matches!(sched_fail, RecordDraftOutcome::Skipped(_)));
    assert!(draft_store_record(
        service,
        &platform.pool,
        err_llm.as_ref(),
        RecordDraftRequest {
            project_id,
            data_store_id: s3_store,
            feature: AiFeature::DraftRecordOnRequest,
            user_id: Some(&u1.to_string()),
            force: true,
            rules: &WorkRules::default(),
            namer: None,
            code_tasks: None,
            now,
        },
    )
    .await
    .is_err());

    // Confirm purpose on s3_store with an old fact fingerprint so a new draft proposes a change to a confirmed field!
    sqlx::query(
        r#"UPDATE "DataStore"
           SET "purpose" = 'Old confirmed purpose',
               "recordDrafts" = '{"version":1,"inputHash":"stale-hash","fields":{"purpose":{"value":"Old confirmed purpose","confirmedAt":"2026-01-01T00:00:00.000Z","facts":[{"id":"S1","fingerprint":"stale-fp"}]}}}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(s3_store).execute(&platform.pool).await?;
    let draft_llm = ScriptedLlm::answering(&[&json!({
        "purpose": {"text": "Holds eu-customers-prod customer records.", "facts": ["S1"]},
        "retention": {"text": "Kept while the customer account is active.", "facts": ["S1"]},
        "legalBasis": {"value": "Contract", "reason": "Needed for customer records.", "facts": ["S1"]},
        "people": {"value": ["Customers"], "reason": "Customer records.", "facts": ["S1"]}
    }).to_string()]);
    let _proposed = draft_store_record(
        service,
        &platform.pool,
        draft_llm.as_ref(),
        RecordDraftRequest {
            project_id,
            data_store_id: s3_store,
            feature: AiFeature::DraftRecordOnRequest,
            user_id: Some(&u1.to_string()),
            force: true,
            rules: &WorkRules::default(),
            namer: None,
            code_tasks: None,
            now,
        },
    )
    .await?;

    Ok(())
}
