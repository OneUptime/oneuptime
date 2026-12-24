//! Wave 3B behavioral integration tests (Part 2) against real PostgreSQL, ClickHouse, scripted
//! mock LLMs, and local mock cloud endpoints:
//! - `ai/proposal_actions`, `ai/proposals`, `ai/scan_tuning`, `ai/record_draft`, `actions/proposals`
//! - `cloud/runner`, `telemetry/scanner/{sampling, finalize, statements}`
//! - `evaluator`, `reconciler`, `access`, `ai/owners/{writes, reader, planner}`,
//!   `ai/group_timelines`, `ai/group_fix_proof`, `ai/dossier`, `ai/input`, `record_of_processing`

use crate::common::TestResult;
use crate::support::Platform;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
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
use ou_domain_platform::data_security::actions::gates::ActionContext;
use ou_domain_platform::data_security::actions::proposals::{
    build_decide_title, check_decide_proposal, describe_share, execute_query_proposals,
    prepare_decide_proposal,
};
use ou_domain_platform::data_security::ai::call::Feature;
use ou_domain_platform::data_security::ai::dossier::{
    declared_code_kind_name, read_dossier, read_store,
};
use ou_domain_platform::data_security::ai::group_fix_proof::{
    is_issue_closed_by_group_fix, proof_standing, prove_for_project, read_expected_actions,
    ProofIssue, ProofStanding,
};
use ou_domain_platform::data_security::ai::group_timelines::{
    data_security_ai_page_url, expire_waiting_for_group, group_dismissed_line, group_expired_line,
    group_proposed_line, on_dismissed, on_proposed, proposal_action_of_issues,
    read_proposal_issue_ids, read_waiting_issue_ids, GroupProposalExpiry,
};
use ou_domain_platform::data_security::ai::input::{
    build_pull_request_review_prompt, build_rule_from_sentence_prompt, customer_code,
    AiPullRequestCandidate, AiPullRequestFileDiff, DataTypeNamer, Marks,
};
use ou_domain_platform::data_security::ai::owners::actions::Maker;
use ou_domain_platform::data_security::ai::owners::planner::{
    describe_evidence, has_owners, owners_plan_key, to_change, Planner,
};
use ou_domain_platform::data_security::ai::owners::proposal::{
    Candidate, Confidence, Evidence, EvidenceSource, OwnerKind, OwnerRef, OwnersPlan, Unmatched,
};
use ou_domain_platform::data_security::ai::owners::reader::{
    owned_store_ids, read_directory, read_new_owner_stores, read_owner_store, read_services,
    CodeOwnersFileCache,
};
use ou_domain_platform::data_security::ai::owners::writes::{
    add_owners, add_owners_refusal, name_owners, owners_refusal, read_owner_changes,
    read_owner_rows, remove_owners, remove_owners_refusal,
};
use ou_domain_platform::data_security::ai::plan::{
    without_asking_verdict, Autonomy, ChangeFacts, ChangeSafety, ProposalKind, WorkDecision,
    WorkRules,
};
use ou_domain_platform::data_security::ai::proposal_actions::{
    approve, dismiss, fingerprint_of, undo, ApproveAsk, Press, DISMISS_PERMISSION_MESSAGE,
    DISMISS_REASON_REQUIRED_MESSAGE, KIND_NOT_MADE_MESSAGE, NOT_UNDOABLE_MESSAGE,
    PROPOSAL_ALREADY_APPROVED_FIRST_MESSAGE, PROPOSAL_APPROVER_MUST_BE_A_PERSON_MESSAGE,
    PROPOSAL_CHANGED_SINCE_SHOWN_MESSAGE, PROPOSAL_TAKES_NO_CHANGES_MESSAGE,
    PROPOSAL_TWO_APPROVALS_TAKE_NO_CHANGES_MESSAGE,
};
use ou_domain_platform::data_security::ai::proposals::{
    count_changes_without_asking_this_hour, expire_waiting_in_lane, plan_lane, propose,
    PlanOutcome, PlannedChange, Proposal,
};
use ou_domain_platform::data_security::ai::record_draft::{
    draft_store_record, run_record_drafts_for_project, RecordDraftOutcome, RecordDraftRequest,
};
use ou_domain_platform::data_security::ai::scan_tuning::{
    add_scan_exclusion_refusal, apply_add_scan_exclusion, apply_turn_off_data_type,
    get_scan_exclusion_for, plan_add_scan_exclusion, plan_turn_off_data_type,
    propose_scan_tuning_for_project, read_add_scan_exclusion_plan, read_turn_off_data_type_plan,
    turn_off_data_type_refusal, undo_add_scan_exclusion, undo_turn_off_data_type,
    AddScanExclusionPlan, TurnOffDataTypePlan,
};
use ou_domain_platform::data_security::checks::SENSITIVE_DATA_IN_TELEMETRY;
use ou_domain_platform::data_security::cloud::runner::{
    build_posture_changes_statement, connection_data_security_level, due_connections,
    read_connection, ConnectionReadOutcome,
};
use ou_domain_platform::data_security::cloud_region_country::KnownCloudRegion;
use ou_domain_platform::data_security::declared_stores::DECLARED_STORES;
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::data_security::kinds::{kind, telemetry_store_key};
use ou_domain_platform::data_security::record_of_processing::{
    legal_basis, read_record_field_value, read_store_record_drafts, record_field_draft_action,
    record_field_status, RecordDraftSkip, RecordField, RecordFieldStatus, RecordFieldValue,
};
use ou_domain_platform::data_security::telemetry::scanner::{
    is_project_telemetry_scannable, read_metric_cursors, scan_project_telemetry_job,
    telemetry_left_out, telemetry_scan_projects,
};
use ou_model_hooks::DashboardUrl;
use ou_workers::executors::support::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Debug, Default)]
struct ScriptedLlm {
    answers: Mutex<Vec<Result<String, String>>>,
    blocker: Mutex<Option<&'static str>>,
}

impl ScriptedLlm {
    fn answering(answers: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().map(|s| Ok((*s).to_string())).collect()),
            blocker: Mutex::new(None),
        })
    }

    fn with_blocker(blocker: &'static str) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(Vec::new()),
            blocker: Mutex::new(Some(blocker)),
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
        Ok(*self.blocker.lock())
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
// Test 5: ai/proposal_actions, ai/proposals, ai/scan_tuning, ai/record_draft, actions/proposals
// ============================================================================

#[tokio::test]
async fn ai_proposals_proposal_actions_scan_tuning_and_record_drafts() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let service = deps.service.as_ref();
    let now = Utc::now();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    // 1. Scan tuning pure helpers & AI off
    assert!(read_turn_off_data_type_plan(None).is_none());
    assert!(read_turn_off_data_type_plan(Some(&json!({"dataTypeId": "not-builtin"}))).is_none());
    assert!(
        read_add_scan_exclusion_plan(Some(&json!({"dataStoreId": "", "exclusion": ""}))).is_none()
    );
    assert_eq!(
        get_scan_exclusion_for(
            Some(kind::TELEMETRY_LOGS),
            Some("attributes.x"),
            Some("Attribute")
        )
        .as_deref(),
        Some("attributes.x")
    );
    assert_eq!(
        get_scan_exclusion_for(
            Some(kind::POSTGRESQL),
            Some("public.users.note"),
            Some("Column")
        )
        .as_deref(),
        Some("public.users.note")
    );
    assert!(
        get_scan_exclusion_for(Some(kind::AWS_S3_BUCKET), Some("a.csv"), Some("File")).is_none()
    );
    assert_eq!(plan_lane("turn-off:email-address"), "turn-off");
    assert!(!describe_share(9, 10).is_empty());

    let off_tune = propose_scan_tuning_for_project(&deps, project_id, now).await;
    assert_eq!(off_tune.skipped, Some("ai-off"));

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#)
        .bind(project_id).execute(&platform.pool).await?;

    // Create 2 users (owner1, owner2) + viewer
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let viewer = Uuid::new_v4();
    for (uid, email, name) in [
        (u1, "alice@acme.io", "Alice"),
        (u2, "bob@acme.io", "Bob"),
        (viewer, "view@acme.io", "Viewer"),
    ] {
        sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, $3, $4)"#)
            .bind(uid).bind(email).bind(name).bind(uid.to_string())
            .execute(&platform.pool).await?;
    }
    let owners_team = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Owners', 'owners')"#)
        .bind(owners_team).bind(project_id)
        .execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(owners_team).bind(u1)
        .execute(&platform.pool).await?;
    let owner1_props = props_with_perms(platform.project, u1, &["ProjectOwner"]);
    let owner2_props = props_with_perms(platform.project, u2, &["ProjectOwner"]);
    let viewer_props = props_with_perms(
        platform.project,
        viewer,
        &["ReadDataSecurityIssue", "ReadDataSecurityAiProposal"],
    );
    let anon_props = InteractionProps::default();

    assert!(turn_off_data_type_refusal(&viewer_props).is_some());
    assert!(add_scan_exclusion_refusal(&viewer_props).is_some());
    assert!(turn_off_data_type_refusal(&owner1_props).is_none());
    assert!(add_scan_exclusion_refusal(&owner1_props).is_none());

    // Seed 2 PG stores + 4 suppressed findings -> propose_scan_tuning_for_project proposes BOTH TurnOffDataType & AddScanExclusion!
    let s1 = Uuid::new_v4();
    let s2 = Uuid::new_v4();
    for (sid, name, sk) in [
        (s1, "Orders PG", "pg:orders"),
        (s2, "Billing PG", "pg:billing"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "environment", "sensitivity", "dataTypeIds", "dataCategories", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, 'aws', 'Production', 'Confidential', '["email-address"]'::jsonb, '["Contact and identity"]'::jsonb, false)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(sk).bind(kind::POSTGRESQL)
        .execute(&platform.pool).await?;
    }
    for (sid, dt, loc) in [
        (s1, "postal-code", "public.orders.ref_code"),
        (s1, "phone-number", "public.orders.ref_code"),
        (s2, "postal-code", "public.billing.zip_code"),
        (s2, "postal-code", "public.billing.alt_zip"),
    ] {
        let fid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
                   "confidence", "matchCount", "valueCount", "isSuppressed", "isAiSuggested", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, 'Contact and identity', 'Internal', $6, 'Column', 'Low', 5, 20, true, false, $7)"#,
        )
        .bind(fid).bind(project_id).bind(sid).bind(format!("fk:{fid}")).bind(dt).bind(loc).bind(now)
        .execute(&platform.pool).await?;
    }
    let tuned = propose_scan_tuning_for_project(&deps, project_id, now).await;
    assert_eq!(tuned.types_proposed, 1);
    assert_eq!(tuned.exclusions_proposed, 1);
    // Repeat run deduplicates already-proposed changes
    let tuned_again = propose_scan_tuning_for_project(&deps, project_id, now).await;
    assert_eq!(tuned_again.types_proposed, 0);
    assert_eq!(tuned_again.exclusions_proposed, 0);

    let prop_rows: Vec<(Uuid, String, Option<Value>, String)> = sqlx::query_as(
        r#"SELECT "_id", "kind", "plan", "title" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "status" = 'Proposed' ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(&platform.pool)
    .await?;
    assert_eq!(prop_rows.len(), 2);
    let (turn_off_id, _, turn_off_plan, turn_off_title) = prop_rows
        .iter()
        .find(|r| r.1 == "TurnOffDataType")
        .ok_or("turn off")?
        .clone();
    let (excl_id, _, excl_plan, _) = prop_rows
        .iter()
        .find(|r| r.1 == "AddScanExclusion")
        .ok_or("excl")?
        .clone();

    // 2. actions/proposals.rs: query + prepare + check!
    let act_ctx = ActionContext {
        state: &platform.state,
        service,
        pool: &platform.pool,
        project_id,
        props: &owner1_props,
    };
    let q_res = execute_query_proposals(&Map::new(), &act_ctx).await?;
    assert!(q_res.data_for_llm.contains("TurnOffDataType"));
    assert!(!build_decide_title(Some("approve"), Some(&turn_off_title))
        .template
        .is_empty());
    assert!(!build_decide_title(Some("dismiss"), Some(&turn_off_title))
        .template
        .is_empty());
    assert!(!build_decide_title(None, None).template.is_empty());

    let mut prep_args = Map::new();
    prep_args.insert(
        "dataSecurityAiProposalId".to_string(),
        json!(turn_off_id.to_string()),
    );
    prep_args.insert("decision".to_string(), json!("approve"));
    let prepped = prepare_decide_proposal(&prep_args, &act_ctx).await?;
    assert!(prepped.arguments.contains_key("expectedPlanFingerprint"));
    assert!(check_decide_proposal(&prep_args, &act_ctx).await?.is_none());
    assert!(check_decide_proposal(&Map::new(), &act_ctx)
        .await?
        .is_some());
    let mut bad_dismiss = Map::new();
    bad_dismiss.insert(
        "dataSecurityAiProposalId".to_string(),
        json!(turn_off_id.to_string()),
    );
    bad_dismiss.insert("decision".to_string(), json!("dismiss"));
    assert!(check_decide_proposal(&bad_dismiss, &act_ctx)
        .await?
        .is_some());

    // 3. proposal_actions: approve, two-approvals, dismiss, undo, and all refusal paths!
    let press_u1 = Press {
        service,
        pool: &platform.pool,
        clickhouse: None,
        props: &owner1_props,
        project_id,
        now,
        code_tasks: None,
        clouds: None,
        secrets: (service.encryption_secret(), None),
        dashboard: &dashboard,
    };
    let press_u2 = Press {
        props: &owner2_props,
        ..press_u1
    };
    let press_viewer = Press {
        props: &viewer_props,
        ..press_u1
    };
    let press_root = Press {
        props: &InteractionProps::root(),
        ..press_u1
    };

    // Non-person approver refused; not found refused; fingerprint mismatch refused; changes refused; unauthorized refused
    assert_eq!(
        approve(
            &press_root,
            &ApproveAsk {
                proposal_id: json!(turn_off_id.to_string()),
                ..ApproveAsk::default()
            }
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(PROPOSAL_APPROVER_MUST_BE_A_PERSON_MESSAGE)
    );
    assert!(approve(
        &press_u1,
        &ApproveAsk {
            proposal_id: json!("not-a-uuid"),
            ..ApproveAsk::default()
        }
    )
    .await
    .is_err());
    assert_eq!(
        approve(
            &press_u1,
            &ApproveAsk {
                proposal_id: json!(turn_off_id.to_string()),
                expected_plan_fingerprint: Some(json!("wrong")),
                ..ApproveAsk::default()
            }
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(PROPOSAL_CHANGED_SINCE_SHOWN_MESSAGE)
    );
    assert_eq!(
        approve(
            &press_u1,
            &ApproveAsk {
                proposal_id: json!(turn_off_id.to_string()),
                changes: Some(json!({"x": 1})),
                ..ApproveAsk::default()
            }
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(PROPOSAL_TAKES_NO_CHANGES_MESSAGE)
    );
    assert!(approve(
        &press_viewer,
        &ApproveAsk {
            proposal_id: json!(turn_off_id.to_string()),
            ..ApproveAsk::default()
        }
    )
    .await
    .is_err());

    // Approve & Undo TurnOffDataType
    let fp_turn_off = fingerprint_of("TurnOffDataType", turn_off_plan.as_ref());
    let app1 = approve(
        &press_u1,
        &ApproveAsk {
            proposal_id: json!(turn_off_id.to_string()),
            expected_plan_fingerprint: Some(json!(fp_turn_off)),
            expected_approval_step: Some(json!("only")),
            changes: None,
        },
    )
    .await?;
    assert_eq!(app1["status"], json!("Applied"));

    // Undo refusal for viewer, then undo by owner1, then undo again -> NOT_UNDOABLE_MESSAGE
    assert!(undo(&press_viewer, &json!(turn_off_id.to_string()))
        .await
        .is_err());
    let un1 = undo(&press_u1, &json!(turn_off_id.to_string())).await?;
    assert_eq!(un1["status"], json!("Undone"));
    assert_eq!(
        undo(&press_u1, &json!(turn_off_id.to_string()))
            .await
            .err()
            .map(|e| e.to_string())
            .as_deref(),
        Some(NOT_UNDOABLE_MESSAGE)
    );

    // Enable two-approvals for riskier changes (`ChangesAccess` requires 2 approvals!)
    sqlx::query(
        r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = true WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"UPDATE "DataSecurityAiProposal" SET "safety" = 'ChangesAccess' WHERE "_id" = $1"#,
    )
    .bind(excl_id)
    .execute(&platform.pool)
    .await?;
    let fp_excl = fingerprint_of("AddScanExclusion", excl_plan.as_ref());
    // Wrong step refused
    assert!(approve(
        &press_u1,
        &ApproveAsk {
            proposal_id: json!(excl_id.to_string()),
            expected_approval_step: Some(json!("only")),
            ..ApproveAsk::default()
        }
    )
    .await
    .is_err());
    // First approval by u1 -> waitsForSecondApproval = true
    let step1 = approve(
        &press_u1,
        &ApproveAsk {
            proposal_id: json!(excl_id.to_string()),
            expected_plan_fingerprint: Some(json!(fp_excl)),
            expected_approval_step: Some(json!("first")),
            changes: None,
        },
    )
    .await?;
    assert_eq!(step1["waitsForSecondApproval"], json!(true));
    let second_step = format!("second:{}", u1.to_string().to_lowercase());
    // Same approver u1 refused on 2nd step
    assert_eq!(
        approve(
            &press_u1,
            &ApproveAsk {
                proposal_id: json!(excl_id.to_string()),
                expected_approval_step: Some(json!(second_step.clone())),
                ..ApproveAsk::default()
            }
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(PROPOSAL_ALREADY_APPROVED_FIRST_MESSAGE)
    );
    // Second approver u2 succeeds!
    let step2 = approve(
        &press_u2,
        &ApproveAsk {
            proposal_id: json!(excl_id.to_string()),
            expected_approval_step: Some(json!(second_step)),
            ..ApproveAsk::default()
        },
    )
    .await?;
    assert_eq!(step2["status"], json!("Applied"));
    let un2 = undo(&press_u2, &json!(excl_id.to_string())).await?;
    assert_eq!(un2["status"], json!("Undone"));

    // Direct apply/undo scan_tuning edge cases (bad plan, missing store, already excluded/turned off)
    let maker_u1 = Maker {
        service,
        pool: &platform.pool,
        project_id,
        props: &owner1_props,
        user_id: &u1.to_string(),
    };
    assert!(apply_turn_off_data_type(&maker_u1, None).await.is_err());
    assert!(apply_add_scan_exclusion(&maker_u1, None).await.is_err());
    assert!(apply_add_scan_exclusion(
        &maker_u1,
        Some(&json!({"dataStoreId": "not-uuid", "exclusion": "a.b"}))
    )
    .await
    .is_err());
    assert!(apply_add_scan_exclusion(
        &maker_u1,
        Some(&json!({"dataStoreId": Uuid::new_v4().to_string(), "exclusion": "a.b"}))
    )
    .await
    .is_err());
    let t_plan = plan_turn_off_data_type(&TurnOffDataTypePlan {
        data_type_id: "postal-code".to_string(),
        data_type_name: String::new(),
        findings: 3,
        stores: 2,
    });
    let tm1 = apply_turn_off_data_type(&maker_u1, Some(&t_plan.plan)).await?;
    let tm2 = apply_turn_off_data_type(&maker_u1, Some(&t_plan.plan)).await?;
    assert!(tm2.summary_markdown.contains("already"));
    let _ = undo_turn_off_data_type(&maker_u1, Some(&tm1.result)).await?;
    let u_noop = undo_turn_off_data_type(&maker_u1, Some(&tm2.result)).await?;
    assert!(u_noop.contains("already"));
    let e_plan = plan_add_scan_exclusion(&AddScanExclusionPlan {
        data_store_id: s1.to_string(),
        store_name: String::new(),
        location: "public.orders.ref_code".to_string(),
        exclusion: "public.orders.ref_code".to_string(),
        findings: 2,
        data_type_ids: vec!["postal-code".to_string()],
    });
    let em1 = apply_add_scan_exclusion(&maker_u1, Some(&e_plan.plan)).await?;
    let em2 = apply_add_scan_exclusion(&maker_u1, Some(&e_plan.plan)).await?;
    assert!(em2.summary_markdown.contains("already"));
    let _ = undo_add_scan_exclusion(&maker_u1, Some(&e_plan.plan), Some(&em1.result)).await?;
    let ue_noop = undo_add_scan_exclusion(&maker_u1, None, Some(&em2.result)).await?;
    assert!(ue_noop.contains("already"));

    // Dismiss refusals + valid dismiss + unknown kind + failed proposal + two-approval changes refusal
    let unknown_pid = Uuid::new_v4();
    let bad_plan_pid = Uuid::new_v4();
    let dismiss_pid = Uuid::new_v4();
    let two_ch_pid = Uuid::new_v4();
    for (pid, k, safety, plan_val) in [
        (unknown_pid, "UnknownKind", "ChangesWhoIsTold", json!({})),
        (
            bad_plan_pid,
            "TurnOffDataType",
            "ChangesWhoIsTold",
            json!({"dataTypeId": "bad"}),
        ),
        (
            dismiss_pid,
            "SetStoreOwners",
            "ChangesWhoIsTold",
            json!({"dataStoreId": s1.to_string()}),
        ),
        (
            two_ch_pid,
            "SetStoreOwners",
            "ChangesAccess",
            json!({"dataStoreId": s1.to_string(), "owners": [{"kind": "User", "id": u1.to_string()}]}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataStoreId",
                   "kind", "work", "safety", "status", "title", "plan", "planKey", "planFingerprint", "autonomy")
               VALUES ($1, 1, $2, $3, $4, 'Judge', $5, 'Proposed', 'Test Prop', $6, $7, '0123456789abcdef', 'Suggest')"#,
        )
        .bind(pid).bind(project_id).bind(s1).bind(k).bind(safety).bind(plan_val).bind(format!("k:{pid}"))
        .execute(&platform.pool).await?;
    }
    assert_eq!(
        approve(
            &press_u1,
            &ApproveAsk {
                proposal_id: json!(unknown_pid.to_string()),
                ..ApproveAsk::default()
            }
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(KIND_NOT_MADE_MESSAGE)
    );
    // Applying bad TurnOffDataType transitions proposal to Failed!
    assert!(approve(
        &press_u1,
        &ApproveAsk {
            proposal_id: json!(bad_plan_pid.to_string()),
            ..ApproveAsk::default()
        }
    )
    .await
    .is_err());
    let failed_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "_id" = $1"#)
            .bind(bad_plan_pid)
            .fetch_one(&platform.pool)
            .await?;
    assert_eq!(failed_st, "Failed");
    // Two-approvals with changes -> refused!
    assert_eq!(
        approve(
            &press_u1,
            &ApproveAsk {
                proposal_id: json!(two_ch_pid.to_string()),
                changes: Some(json!({"owners": [{"kind": "User", "id": u1.to_string()}]})),
                ..ApproveAsk::default()
            }
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(PROPOSAL_TWO_APPROVALS_TAKE_NO_CHANGES_MESSAGE)
    );
    // Dismiss: unauthorized, empty reason, valid
    assert_eq!(
        dismiss(
            &press_viewer,
            &json!(dismiss_pid.to_string()),
            Some(&json!("nope"))
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(DISMISS_PERMISSION_MESSAGE)
    );
    assert_eq!(
        dismiss(
            &press_u1,
            &json!(dismiss_pid.to_string()),
            Some(&json!("   "))
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(DISMISS_REASON_REQUIRED_MESSAGE)
    );
    let dis_ok = dismiss(
        &press_u1,
        &json!(dismiss_pid.to_string()),
        Some(&json!("We handle this in Terraform.")),
    )
    .await?;
    assert_eq!(dis_ok["status"], json!("Dismissed"));

    // propose() & expire_waiting_in_lane() & count_changes_without_asking_this_hour()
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
    let change_lane = PlannedChange {
        title: "Lane test".to_string(),
        change_markdown: "c".to_string(),
        reason_markdown: "r".to_string(),
        proof_markdown: "p".to_string(),
        undo_markdown: "u".to_string(),
        plan: json!({"dataStoreId": s1.to_string()}),
        plan_key: "lane-x:v1".to_string(),
        safety: None,
        meets_default_conditions: false,
        can_run_without_asking: None,
        is_named_by_rule: false,
    };
    let _p1 = propose(
        &deps,
        Proposal {
            project_id,
            issue: None,
            data_store_id: Some(s1),
            group_id: None,
            kind: ProposalKind::SetStoreOwners,
            change: &change_lane,
            work: &work_sug,
            verdict: v_ask,
            risk_score: Some(20),
            now,
            code_tasks: None,
            clouds: None,
        },
    )
    .await?;
    let expired_cnt = expire_waiting_in_lane(
        &platform.pool,
        project_id,
        ProposalKind::SetStoreOwners,
        "lane-x",
        now,
    )
    .await?;
    assert!(expired_cnt >= 1);
    let _cnt_hr = count_changes_without_asking_this_hour(&platform.pool, project_id, now).await?;

    // 4. Record of processing drafting (`ai/record_draft.rs` & `record_of_processing.rs`)
    let decl_store = Uuid::new_v4();
    let non_pii_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "dataCategories", "isArchived")
           VALUES ($1, 1, $2, 'Events', 'oneuptime:security-events', $3, '["Contact and identity"]'::jsonb, false)"#,
    )
    .bind(decl_store).bind(project_id).bind(DECLARED_STORES[0].kind)
    .execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "dataCategories", "isArchived")
           VALUES ($1, 1, $2, 'Metrics Cache', 'redis:cache', $3, '["Secrets and credentials"]'::jsonb, false)"#,
    )
    .bind(non_pii_store).bind(project_id).bind(kind::REDIS)
    .execute(&platform.pool).await?;

    let dummy_llm = ScriptedLlm::answering(&[]);
    assert_eq!(
        draft_store_record(
            service,
            &platform.pool,
            dummy_llm.as_ref(),
            RecordDraftRequest {
                project_id,
                data_store_id: decl_store,
                feature: Feature::DraftRecord,
                user_id: None,
                force: false,
                rules: &WorkRules::default(),
                namer: None,
                code_tasks: None,
                now,
            }
        )
        .await?,
        RecordDraftOutcome::Skipped(RecordDraftSkip::Declared)
    );
    assert_eq!(
        draft_store_record(
            service,
            &platform.pool,
            dummy_llm.as_ref(),
            RecordDraftRequest {
                project_id,
                data_store_id: non_pii_store,
                feature: Feature::DraftRecord,
                user_id: None,
                force: false,
                rules: &WorkRules::default(),
                namer: None,
                code_tasks: None,
                now,
            }
        )
        .await?,
        RecordDraftOutcome::Skipped(RecordDraftSkip::NotPersonalData)
    );
    let blocked_llm = ScriptedLlm::with_blocker(ou_ai::run_queue::PROVIDER_MISSING);
    assert_eq!(
        draft_store_record(
            service,
            &platform.pool,
            blocked_llm.as_ref(),
            RecordDraftRequest {
                project_id,
                data_store_id: s1,
                feature: Feature::DraftRecord,
                user_id: None,
                force: false,
                rules: &WorkRules::default(),
                namer: None,
                code_tasks: None,
                now,
            }
        )
        .await?,
        RecordDraftOutcome::Skipped(RecordDraftSkip::NoLlmProvider)
    );

    let draft_json = json!({
        "purpose": {"text": "Stores customer order records for the Orders PG database.", "facts": ["F1"]},
        "retention": {"text": "Retained while the customer order record is active.", "facts": ["F1"]},
        "legalBasis": {"value": "Contract", "reason": "Needed to process customer orders.", "facts": ["F1"]},
        "people": {"value": ["Customers"], "reason": "Holds customer order details.", "facts": ["F1"]}
    })
    .to_string();
    let draft_llm = ScriptedLlm::answering(&[&draft_json, &draft_json]);
    let drafted = draft_store_record(
        service,
        &platform.pool,
        draft_llm.as_ref(),
        RecordDraftRequest {
            project_id,
            data_store_id: s1,
            feature: Feature::DraftRecordOnRequest,
            user_id: Some(&u1.to_string()),
            force: false,
            rules: &WorkRules::default(),
            namer: None,
            code_tasks: None,
            now,
        },
    )
    .await?;
    assert!(matches!(drafted, RecordDraftOutcome::Drafted { .. }));

    // Re-running with same input_hash -> NothingToDraft
    let again = draft_store_record(
        service,
        &platform.pool,
        draft_llm.as_ref(),
        RecordDraftRequest {
            project_id,
            data_store_id: s1,
            feature: Feature::DraftRecord,
            user_id: None,
            force: false,
            rules: &WorkRules::default(),
            namer: None,
            code_tasks: None,
            now,
        },
    )
    .await?;
    assert_eq!(
        again,
        RecordDraftOutcome::Skipped(RecordDraftSkip::NothingToDraft)
    );

    // Daily automatic run drafts s2 (s1 already drafted)
    let run_out =
        run_record_drafts_for_project(&deps, draft_llm.as_ref(), None, project_id, now).await;
    assert_eq!(run_out.stores_drafted, 1);

    // Null answer on forced re-draft hits NothingHeld branch too
    let null_llm = ScriptedLlm::answering(&[
        &json!({"purpose": null, "retention": null, "legalBasis": null, "people": null})
            .to_string(),
    ]);
    let held = draft_store_record(
        service,
        &platform.pool,
        null_llm.as_ref(),
        RecordDraftRequest {
            project_id,
            data_store_id: s2,
            feature: Feature::DraftRecordOnRequest,
            user_id: Some(&u1.to_string()),
            force: true,
            rules: &WorkRules::default(),
            namer: None,
            code_tasks: None,
            now,
        },
    )
    .await?;
    assert_eq!(
        held,
        RecordDraftOutcome::Skipped(RecordDraftSkip::NothingHeld)
    );

    // Pure record_of_processing helpers
    let raw_drafts: Option<Value> =
        sqlx::query_scalar(r#"SELECT "recordDrafts" FROM "DataStore" WHERE "_id" = $1"#)
            .bind(s1)
            .fetch_one(&platform.pool)
            .await?;
    let parsed_drafts = read_store_record_drafts(raw_drafts.as_ref());
    let val_empty = read_record_field_value(RecordField::Purpose, None);
    assert_eq!(
        record_field_status(&val_empty, parsed_drafts.field(RecordField::Purpose), false),
        RecordFieldStatus::Drafted
    );
    let val_written =
        read_record_field_value(RecordField::LegalBasis, Some(&json!(legal_basis::CONTRACT)));
    assert_eq!(
        record_field_status(&val_written, None, false),
        RecordFieldStatus::Written
    );
    let _act = record_field_draft_action(
        RecordFieldStatus::Drafted,
        parsed_drafts.field(RecordField::Purpose),
        &parsed_drafts.facts,
        parsed_drafts.input_hash.as_deref(),
        "new-hash",
        false,
    );
    assert_eq!(
        RecordFieldValue::People(vec!["Customers".to_string()]).to_text(),
        "Customers"
    );
    let _ = anon_props;

    Ok(())
}

// ============================================================================
// Test 6: cloud/runner.rs + telemetry/scanner/{sampling, finalize, statements}
// ============================================================================

#[tokio::test]
async fn cloud_runner_and_telemetry_scanner_full_pipeline() -> TestResult {
    // 1. Local mock AWS + Azure + GCP cloud server for cloud/runner.rs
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
                         <Arn>arn:aws:sts::111122223333:assumed-role/Read/s</Arn>\
                         <UserId>AROA1:s</UserId>\
                         </GetCallerIdentityResult></GetCallerIdentityResponse>",
                    );
                }
                if text.contains("Policy=") || !text.contains("ExternalId=") {
                    return (
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExternalId required</Message></Error></ErrorResponse>",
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
            "/aws/s3/{region}/",
            any(|| async {
                (
                    StatusCode::OK,
                    "<ListAllMyBucketsResult><Buckets><Bucket><Name>runner-bkt</Name></Bucket></Buckets></ListAllMyBucketsResult>",
                )
            }),
        )
        .route(
            "/aws/s3/{region}/{bucket}",
            any(|Path((_r, _b)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>| async move {
                if q.contains_key("location") {
                    return (StatusCode::OK, "<LocationConstraint>us-east-1</LocationConstraint>").into_response();
                }
                if q.contains_key("publicAccessBlock") {
                    return (StatusCode::OK, "<PublicAccessBlockConfiguration><BlockPublicAcls>true</BlockPublicAcls><IgnorePublicAcls>true</IgnorePublicAcls><BlockPublicPolicy>true</BlockPublicPolicy><RestrictPublicBuckets>true</RestrictPublicBuckets></PublicAccessBlockConfiguration>").into_response();
                }
                (StatusCode::NOT_FOUND, "").into_response()
            }),
        )
        .route(
            "/azure-login/{tenant}/oauth2/v2.0/token",
            any(|| async { (StatusCode::OK, json!({"access_token": "az-tok", "expires_in": 3600}).to_string()) }),
        )
        .route(
            "/azure/subscriptions",
            any(|| async { (StatusCode::OK, json!({"value": [{"subscriptionId": "33333333-3333-3333-3333-333333333333", "displayName": "Prod", "state": "Enabled"}]}).to_string()) }),
        )
        .route(
            "/azure/providers/Microsoft.ResourceGraph/resources",
            any(|| async { (StatusCode::OK, json!({"data": [], "count": 0, "totalRecords": 0}).to_string()) }),
        )
        .route(
            "/azure/{*rest}",
            any(|| async { (StatusCode::OK, json!({"value": []}).to_string()) }),
        )
        .route(
            "/gcp/{*rest}",
            any(|| async { (StatusCode::OK, json!({"items": []}).to_string()) }),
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

    assert_eq!(
        connection_data_security_level(Some(&json!({"dataSecurity": "configuration"}))),
        "configuration"
    );
    assert_eq!(
        connection_data_security_level(Some(&json!({"dataSecurity": "content"}))),
        "content"
    );
    assert_eq!(connection_data_security_level(None), "off");
    assert!(
        build_posture_changes_statement(ch.database(), now - Duration::hours(24))
            .sql
            .contains("cloudAccountId")
    );

    // Missing & off connections -> Skipped
    assert_eq!(
        read_connection(&deps, &clouds, project_id, Uuid::new_v4(), None, now).await?,
        ConnectionReadOutcome::Skipped
    );

    let conn_aws = Uuid::new_v4();
    let conn_azure = Uuid::new_v4();
    let conn_bad = Uuid::new_v4();
    let conn_off = Uuid::new_v4();
    let enc_empty = ou_crypto::encrypt("{}", deps.service.encryption_secret());
    let enc_az = ou_crypto::encrypt(
        &json!({"clientSecret": "az-sec"}).to_string(),
        deps.service.encryption_secret(),
    );
    for (cid, prov, cfg, sec, enabled) in [
        (
            conn_aws,
            "aws",
            json!({"roleArn": "arn:aws:iam::111122223333:role/Read", "externalId": "ext-123", "dataSecurity": "configuration", "regions": ["us-east-1"]}),
            enc_empty.as_str(),
            true,
        ),
        (
            conn_azure,
            "azure",
            json!({"tenantId": "11111111-1111-1111-1111-111111111111", "clientId": "22222222-2222-2222-2222-222222222222", "subscriptionId": "33333333-3333-3333-3333-333333333333", "dataSecurity": "configuration"}),
            enc_az.as_str(),
            true,
        ),
        (
            conn_bad,
            "gcp",
            json!({"projectId": "gcp-p1", "dataSecurity": "configuration"}),
            "not-valid-ciphertext",
            true,
        ),
        (
            conn_off,
            "aws",
            json!({"dataSecurity": "off"}),
            enc_empty.as_str(),
            true,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ($1, 1, $2, 'Conn', $3, $4, $5, $6)"#,
        )
        .bind(cid).bind(project_id).bind(prov).bind(cfg).bind(sec).bind(enabled)
        .execute(&platform.pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "provider", "accountId", "name", "cloudConnectionId")
           VALUES ($1, 1, $2, 'aws', '111122223333', 'Prod', $3)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(conn_aws)
    .execute(&platform.pool).await?;

    assert_eq!(
        read_connection(&deps, &clouds, project_id, conn_off, None, now).await?,
        ConnectionReadOutcome::Skipped
    );

    // due_connections finds never-read connections
    let due1 = due_connections(&platform.pool, Some(&ch), now).await?;
    assert!(due1
        .iter()
        .any(|d| d.cloud_connection_id == conn_aws && d.account_ids.is_none()));

    // read_connection AWS & Azure -> Recorded, GCP bad secrets -> Failed
    let r_aws = read_connection(
        &deps,
        &clouds,
        project_id,
        conn_aws,
        Some(&["111122223333".to_string()]),
        now,
    )
    .await?;
    assert!(
        matches!(r_aws, ConnectionReadOutcome::Recorded { .. }),
        "r_aws={r_aws:?}"
    );
    let r_az = read_connection(&deps, &clouds, project_id, conn_azure, None, now).await?;
    assert!(
        matches!(r_az, ConnectionReadOutcome::Recorded { .. }),
        "r_az={r_az:?}"
    );
    let r_bad = read_connection(&deps, &clouds, project_id, conn_bad, None, now).await?;
    assert!(matches!(r_bad, ConnectionReadOutcome::Failed { .. }));

    // Posture change in ClickHouse after an old (>4h ago) full scan makes conn_aws due scoped to account 111122223333!
    sqlx::query(
        r#"INSERT INTO "DataSecurityScan" ("_id", "version", "projectId", "cloudConnectionId", "kind", "status", "startedAt", "finishedAt")
           VALUES ($1, 1, $2, $3, 'Configuration', 'Succeeded', $4, $4)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(conn_aws).bind(now - Duration::hours(6))
    .execute(&platform.pool).await?;
    store_ch(
        &ch,
        "ChangeEventV1",
        &[json!({
            "projectId": platform.project,
            "time": format_clickhouse_datetime64(now - Duration::hours(1)),
            "timeUnixNano": 1u64,
            "eventId": Uuid::new_v4().to_string(),
            "eventType": "cloud.change",
            "title": "PutBucketPolicy",
            "attributes": {
                "oneuptime.change.source": "cloud",
                "oneuptime.cloud.operation": "s3:PutBucketPolicy",
                "oneuptime.change.status": "succeeded",
                "oneuptime.cloud.changes_posture": "true",
                "cloud.provider": "aws",
                "cloud.account.id": "111122223333"
            },
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now),
        })],
    )
    .await?;
    // Delete the just-recorded scan for conn_aws so the 6h-old full scan is latest!
    sqlx::query(
        r#"DELETE FROM "DataSecurityScan" WHERE "cloudConnectionId" = $1 AND "startedAt" > $2"#,
    )
    .bind(conn_aws)
    .bind(now - Duration::hours(2))
    .execute(&platform.pool)
    .await?;
    let due2 = due_connections(&platform.pool, Some(&ch), now).await?;
    assert!(due2.iter().any(|d| d.cloud_connection_id == conn_aws
        && d.account_ids.as_deref() == Some(&["111122223333".to_string()])));

    // 2. Telemetry scanner full pipeline (`sampling.rs` + `finalize.rs` + `statements.rs`)
    let svc_id = Uuid::new_v4();
    let svc_skip_id = Uuid::new_v4();
    let rum_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "lastSeenAt") VALUES ($1, 1, $2, 'Orders', 'orders', $3)"#)
        .bind(svc_id).bind(project_id).bind(now).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "lastSeenAt") VALUES ($1, 1, $2, 'SkippedSvc', 'skipped', $3)"#)
        .bind(svc_skip_id).bind(project_id).bind(now).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier", "lastSeenAt") VALUES ($1, 1, $2, 'WebApp', 'webapp', 'webapp', $3)"#)
        .bind(rum_id).bind(project_id).bind(now).execute(&platform.pool).await?;

    // Store with isContentScanEnabled = false for svc_skip_id + metric cursor for svc_id
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId", "isContentScanEnabled", "isArchived")
           VALUES ($1, 1, $2, 'Skip Logs', $3, $4, $5, false, false)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id)
    .bind(telemetry_store_key(&svc_skip_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS).bind(svc_skip_id)
    .execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId", "isContentScanEnabled", "contentScanState", "isArchived")
           VALUES ($1, 1, $2, 'Orders Metrics', $3, $4, $5, true, '{"metricRotationCursor": 2}'::jsonb, false)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_METRICS))
    .bind(kind::TELEMETRY_METRICS).bind(svc_id)
    .execute(&platform.pool).await?;

    assert!(is_project_telemetry_scannable(&platform.pool, project_id).await?);
    assert!(telemetry_scan_projects(&platform.pool, now)
        .await?
        .contains(&project_id));
    let left_out = telemetry_left_out(&platform.pool, project_id).await?;
    assert!(left_out
        .not_scanned
        .get(kind::TELEMETRY_LOGS)
        .is_some_and(|s| s.contains(&svc_skip_id.to_string())));
    let cursors = read_metric_cursors(&platform.pool, project_id).await;
    assert_eq!(cursors.get(&svc_id.to_string()), Some(&2));

    // Seed all 8 ClickHouse telemetry sources for svc_id + rum_id
    let svc_str = svc_id.to_string();
    let rum_str = rum_id.to_string();
    let t1 = now - Duration::minutes(10);
    store_ch(
        &ch,
        "LogItemV3",
        &[
            json!({
                "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
                "time": format_clickhouse_datetime64(t1), "timeUnixNano": 1u64, "severityText": "INFO", "severityNumber": 9,
                "attributes": {"user.email": "alice@acme.io"}, "body": "Sent receipt to alice@acme.io",
                "traceId": "t1", "spanId": "s1", "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
            json!({
                "projectId": platform.project, "primaryEntityId": rum_str, "primaryEntityType": "RealUserMonitor",
                "time": format_clickhouse_datetime64(t1), "timeUnixNano": 2u64, "severityText": "INFO", "severityNumber": 9,
                "attributes": {"user.email": "browser@acme.io"}, "body": "Browser log", "sessionId": "rum-s1",
                "traceId": "t2", "spanId": "s2", "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
        ],
    ).await?;
    store_ch(
        &ch,
        "SpanItemV3",
        &[
            json!({
                "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
                "startTime": format_clickhouse_datetime64(t1), "endTime": format_clickhouse_datetime64(t1 + Duration::milliseconds(5)),
                "startTimeUnixNano": 1u64, "endTimeUnixNano": 2u64, "traceId": "t1", "spanId": "s1", "name": "POST /pay",
                "kind": "SpanKindServer", "isLlmSpan": 0, "attributes": {"customer.email": "bob@acme.io"},
                "events": json!([{"name": "paid", "attributes": {"email": "bob@acme.io"}}]).to_string(),
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
            json!({
                "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
                "startTime": format_clickhouse_datetime64(t1), "endTime": format_clickhouse_datetime64(t1 + Duration::milliseconds(5)),
                "startTimeUnixNano": 3u64, "endTimeUnixNano": 4u64, "traceId": "t3", "spanId": "s3", "name": "llm.chat",
                "kind": "SpanKindClient", "isLlmSpan": 1, "attributes": {"gen_ai.prompt.0.content": "Hi carol@acme.io"},
                "events": "[]", "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
            json!({
                "projectId": platform.project, "primaryEntityId": rum_str, "primaryEntityType": "RealUserMonitor",
                "startTime": format_clickhouse_datetime64(t1), "endTime": format_clickhouse_datetime64(t1 + Duration::milliseconds(5)),
                "startTimeUnixNano": 5u64, "endTimeUnixNano": 6u64, "traceId": "t4", "spanId": "s4", "name": "click",
                "kind": "SpanKindClient", "isLlmSpan": 0, "sessionId": "rum-s1", "attributes": {"user.email": "rum@acme.io"},
                "events": "[]", "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
        ],
    ).await?;
    store_ch(
        &ch,
        "ExceptionItemV3",
        &[json!({
            "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(t1), "timeUnixNano": 1u64, "exceptionType": "Err",
            "message": "Fail for dave@acme.io", "stackTrace": "at f (a.ts:1)", "parsedFrames": "[]",
            "fingerprint": "fp1", "attributes": {"customer.email": "dave@acme.io"},
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
        })],
    ).await?;
    store_ch(
        &ch,
        "MetricItemV3",
        &[json!({
            "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(t1), "timeUnixNano": 1u64, "name": "orders.eve@acme.io.total",
            "metricPointType": "Sum", "attributes": {"user.email": "eve@acme.io"}, "attributeKeys": ["user.email"], "value": 1.0,
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
        })],
    ).await?;
    store_ch(
        &ch,
        "RumSessionV1",
        &[json!({
            "projectId": platform.project, "rumApplicationId": rum_str, "sessionId": "rum-s1",
            "startTime": format_clickhouse_datetime64(t1), "endTime": format_clickhouse_datetime64(t1 + Duration::seconds(10)),
            "attributes": {}, "tags": {"email": "frank@acme.io"}, "identifiedUserLabel": "frank@acme.io",
            "identifiedUserTraits": {"email": "frank@acme.io"}, "entryUrl": "https://shop.io/", "appVersion": "1.0.0",
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
        })],
    ).await?;

    let scan_out = scan_project_telemetry_job(&deps, project_id, now).await?;
    assert!(
        scan_out.stores_scanned >= 5,
        "expected >=5 telemetry stores scanned, got {scan_out:?}"
    );
    assert!(scan_out.findings_written >= 5);

    server.abort();
    Ok(())
}

// ============================================================================
// Test 7: evaluator, reconciler, access, ai/owners, group_timelines, group_fix_proof, dossier, input
// ============================================================================

#[tokio::test]
async fn evaluator_reconciler_owners_group_timelines_proof_dossier_and_input() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let service = deps.service.as_ref();
    let now = Utc::now();
    let dashboard = DashboardUrl::new(true, "app.example.com");

    // 1. Seed rich project for evaluate_project (custom data type, residency rule, check settings,
    //    S3 + PG + Telemetry stores, findings, owners, grants, copy & AI flows, security case)
    let custom_dt = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityCustomDataType" ("_id", "version", "projectId", "name", "category", "sensitivity", "pattern", "isEnabled")
           VALUES ($1, 1, $2, 'Patient ID', 'Health', 'Restricted', 'PAT-\\d{6}', true)"#,
    )
    .bind(custom_dt).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityResidencyRule" ("_id", "version", "projectId", "name", "dataCategories", "subjectCountries", "allowedRegions", "isEnabled")
           VALUES ($1, 1, $2, 'EU Only', '["Contact and identity"]'::jsonb, '["DE"]'::jsonb, '["eu-west-1"]'::jsonb, true)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityCheckSetting" ("_id", "version", "projectId", "checkId", "isEnabled", "severityOverride")
           VALUES ($1, 1, $2, 'unencrypted-at-rest', true, 'Critical'), ($3, 1, $2, 'no-versioning', false, NULL)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(Uuid::new_v4())
    .execute(&platform.pool).await?;

    let svc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Checkout', 'checkout')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;

    let s3_id = Uuid::new_v4();
    let pg_stg_id = Uuid::new_v4();
    let tel_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "region",
               "environment", "posture", "estimatedRecords", "isArchived", "cloudTags")
           VALUES ($1, 1, $2, 'Public Bucket', 's3:pub', $3, 'aws', 'us-east-1', 'Production', $4, 10000, false, '{"owner":"platform"}'::jsonb)"#,
    )
    .bind(s3_id).bind(project_id).bind(kind::AWS_S3_BUCKET)
    .bind(json!({"_fromCloudApi": true, "publicRead": true, "encryptedAtRest": false, "blockPublicAccess": false, "versioning": false}))
    .execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "region",
               "environment", "posture", "contentScanState", "tableHealthCollectedAt", "newPersonalDataColumns", "isArchived")
           VALUES ($1, 1, $2, 'Staging PG', 'pg:stg', $3, 'aws', 'us-east-1', 'Staging', $4, $5, $6, $7, false)"#,
    )
    .bind(pg_stg_id).bind(project_id).bind(kind::POSTGRESQL)
    .bind(json!({"_fromCloudApi": true, "encryptedAtRest": true}))
    .bind(json!({"plaintextPasswordFields": ["public.users.password_plain"]}))
    .bind(now)
    .bind(json!([{"column": "public.users.ssn", "dataType": "US SSN", "firstSeenAt": now.to_rfc3339()}]))
    .execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId", "isArchived")
           VALUES ($1, 1, $2, 'Checkout Logs', $3, $4, $5, false)"#,
    )
    .bind(tel_id).bind(project_id)
    .bind(telemetry_store_key(&svc_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS).bind(svc_id)
    .execute(&platform.pool).await?;

    // Findings on S3 (DE IBAN -> triggers EU residency violation + High sensitivity), PG (custom type), Tel (unscrubbed + scrubbed)
    for (sid, dt, loc, scrubbed) in [
        (s3_id, "iban", "customers.csv", false),
        (s3_id, "email-address", "customers.csv", false),
        (
            pg_stg_id,
            &format!("custom:{custom_dt}"),
            "public.patients.pat_id",
            false,
        ),
        (tel_id, "email-address", "body", false),
        (tel_id, "aws-access-key-id", "attributes.key", true),
    ] {
        let fid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "dataTypeName", "dataCategory", "sensitivity", "location", "locationKind",
                   "confidence", "matchCount", "valueCount", "isScrubbed", "isConfirmed", "isSuppressed", "isAiSuggested", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, 'Contact and identity', 'Confidential', $6, 'File', 'High', 10, 20, $7, true, false, false, $8)"#,
        )
        .bind(fid).bind(project_id).bind(sid).bind(format!("fk:{fid}")).bind(dt).bind(loc).bind(scrubbed).bind(now)
        .execute(&platform.pool).await?;
    }

    // Grants (public, external, unused, traced service) & Copy/AI flows
    for (ak, principal, ptype, ext, publ, traced, unused, last_used) in [
        ("ak:pub", "*", "Public", true, true, false, false, Some(now)),
        (
            "ak:old",
            "arn:aws:iam::999988887777:role/Old",
            "IAMRole",
            true,
            false,
            false,
            true,
            Some(now - Duration::days(120)),
        ),
        (
            "ak:svc",
            &svc_id.to_string(),
            "Service",
            false,
            false,
            true,
            false,
            Some(now),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreAccess" ("_id", "version", "projectId", "dataStoreId", "accessKey",
                   "principal", "principalName", "principalType", "accessLevel", "grantedVia",
                   "isExternal", "isPublic", "isSeenInTraces", "isUnused", "lastUsedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, $6, 'ReadWrite', 'BucketPolicy', $7, $8, $9, $10, $11)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(s3_id).bind(ak).bind(principal).bind(ptype)
        .bind(ext).bind(publ).bind(traced).bind(unused).bind(last_used)
        .execute(&platform.pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO "DataSecurityFlow" ("_id", "version", "projectId", "flowKey", "kind",
               "sourceDataStoreId", "destinationDataStoreId", "destination", "overlapPercent", "callCount")
           VALUES ($1, 1, $2, 'copy:1', 'Copy', $3, $4, NULL, 75, 1),
                  ($5, 1, $2, 'ai:1', 'AiProvider', $3, NULL, 'openai', 0, 5)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(s3_id).bind(pg_stg_id).bind(Uuid::new_v4())
    .execute(&platform.pool).await?;

    // Run evaluate_project (pass 1 opens issues, writes identities)
    let ev1 = evaluate_project(&deps, project_id, now).await?;
    assert_eq!(ev1.stores, 3);
    assert!(ev1.opened >= 3);

    // Fix S3 posture + re-run evaluate_project -> resolves issues (exercises reconciler resolve!)
    sqlx::query(
        r#"UPDATE "DataStore" SET "posture" = '{"_fromCloudApi":true,"publicRead":false,"encryptedAtRest":true,"blockPublicAccess":true,"versioning":true}'::jsonb WHERE "_id" = $1"#,
    )
    .bind(s3_id).execute(&platform.pool).await?;
    let ev2 = evaluate_project(&deps, project_id, now + Duration::minutes(5)).await?;
    assert!(ev2.closed >= 1);

    // Disable config scan -> returns empty EvaluationResult
    sqlx::query(
        r#"UPDATE "DataSecuritySetting" SET "isConfigurationScanEnabled" = false WHERE "projectId" = $1"#,
    )
    .bind(project_id).execute(&platform.pool).await?;
    let ev_off = evaluate_project(&deps, project_id, now).await?;
    assert_eq!(ev_off.stores, 0);

    // 2. ai/owners/{reader, planner, writes}
    let team_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Platform', 'platform')"#)
        .bind(team_id).bind(project_id).execute(&platform.pool).await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ada@acme.io', 'Ada', 'ada')"#)
        .bind(user_id).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(team_id).bind(user_id)
    .execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(team_id)
    .execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "ServiceOwnerTeam" ("_id", "version", "projectId", "serviceId", "teamId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(svc_id)
    .bind(team_id)
    .execute(&platform.pool)
    .await?;

    // Re-insert traced-service access row (compute_project_flows refreshes traced rows during evaluate_project)
    sqlx::query(
        r#"INSERT INTO "DataStoreAccess" ("_id", "version", "projectId", "dataStoreId", "accessKey",
               "principal", "principalName", "principalType", "accessLevel", "grantedVia",
               "isExternal", "isPublic", "isSeenInTraces", "isUnused", "lastUsedAt")
           VALUES ($1, 1, $2, $3, 'ak:svc2', $4, 'Checkout', 'Service', 'ReadWrite', 'Trace', false, false, true, false, $5)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(s3_id).bind(svc_id.to_string()).bind(now)
    .execute(&platform.pool).await?;

    let dir = read_directory(&platform.pool, project_id).await?;
    let owner_store = read_owner_store(&platform.pool, project_id, s3_id)
        .await?
        .ok_or("owner store")?;
    let _new_stores = read_new_owner_stores(
        &platform.pool,
        project_id,
        None,
        now - Duration::days(1),
        50,
    )
    .await?;
    assert!(owned_store_ids(&platform.pool, project_id, &[s3_id])
        .await?
        .is_empty());
    let (svc_facts, svc_cnt) = read_services(&platform.pool, project_id, &owner_store).await?;
    assert!(svc_cnt >= 1 && !svc_facts.is_empty());

    // Pure describe_evidence + to_change across ALL 5 EvidenceSource variants (matched + unmatched)
    let c_team = Candidate {
        reference: "C1".to_string(),
        id: team_id.to_string(),
        kind: OwnerKind::Team,
        name: "Platform".to_string(),
        can_open_store: true,
        evidence_ids: vec!["E1".to_string()],
    };
    let c_user = Candidate {
        reference: "C2".to_string(),
        id: user_id.to_string(),
        kind: OwnerKind::User,
        name: "Ada".to_string(),
        can_open_store: false,
        evidence_ids: vec!["E7".to_string()],
    };
    let cands = vec![c_team.clone(), c_user.clone()];
    for ev in [
        Evidence {
            id: "E1".to_string(),
            source: Some(EvidenceSource::CloudTag),
            owners: vec![OwnerRef {
                kind: OwnerKind::Team,
                id: team_id.to_string(),
            }],
            tag_key: Some("owner".to_string()),
            tag_value: Some("platform".to_string()),
            ..Evidence::default()
        },
        Evidence {
            id: "E2".to_string(),
            source: Some(EvidenceSource::CloudTag),
            owners: Vec::new(),
            unmatched: Some(Unmatched::NoMemberWithEmail),
            tag_key: Some("owner".to_string()),
            tag_value: Some("ghost@acme.io".to_string()),
            ..Evidence::default()
        },
        Evidence {
            id: "E3".to_string(),
            source: Some(EvidenceSource::ServiceOwners),
            owners: vec![OwnerRef {
                kind: OwnerKind::Team,
                id: team_id.to_string(),
            }],
            service_name: Some("Checkout".to_string()),
            is_service_telemetry: true,
            ..Evidence::default()
        },
        Evidence {
            id: "E4".to_string(),
            source: Some(EvidenceSource::ServiceOwners),
            owners: Vec::new(),
            service_name: Some("Orphan".to_string()),
            is_service_telemetry: false,
            ..Evidence::default()
        },
        Evidence {
            id: "E5".to_string(),
            source: Some(EvidenceSource::CodeOwners),
            owners: vec![OwnerRef {
                kind: OwnerKind::Team,
                id: team_id.to_string(),
            }],
            file_path: Some("infra/s3.tf".to_string()),
            repository_name: Some("acme/infra".to_string()),
            code_owners_path: Some(".github/CODEOWNERS".to_string()),
            code_owner: Some("@acme/platform".to_string()),
            ..Evidence::default()
        },
        Evidence {
            id: "E6".to_string(),
            source: Some(EvidenceSource::CodeOwners),
            owners: Vec::new(),
            unmatched: Some(Unmatched::NoTeamNamed),
            file_path: Some("infra/s3.tf".to_string()),
            repository_name: Some("acme/infra".to_string()),
            code_owners_path: Some("CODEOWNERS".to_string()),
            code_owner: Some("@acme/ghost".to_string()),
            ..Evidence::default()
        },
        Evidence {
            id: "E7".to_string(),
            source: Some(EvidenceSource::ChangedBy),
            owners: vec![OwnerRef {
                kind: OwnerKind::User,
                id: user_id.to_string(),
            }],
            change_count: Some(3),
            last_changed_at: Some("2025-03-10T10:00:00Z".to_string()),
            operation: Some("s3:PutBucketPolicy".to_string()),
            ..Evidence::default()
        },
        Evidence {
            id: "E8".to_string(),
            source: Some(EvidenceSource::AddedBy),
            owners: vec![OwnerRef {
                kind: OwnerKind::User,
                id: user_id.to_string(),
            }],
            ..Evidence::default()
        },
    ] {
        assert!(!describe_evidence(&ev, &cands).as_str().is_empty());
    }
    let plan_obj = OwnersPlan {
        data_store_id: s3_id.to_string(),
        data_store_name: "Public Bucket".to_string(),
        owners: cands.clone(),
        candidates: cands.clone(),
        evidence: vec![Evidence {
            id: "E1".to_string(),
            source: Some(EvidenceSource::CloudTag),
            owners: vec![OwnerRef {
                kind: OwnerKind::Team,
                id: team_id.to_string(),
            }],
            tag_key: Some("owner".to_string()),
            tag_value: Some("platform".to_string()),
            ..Evidence::default()
        }],
        rests_on: vec!["E1".to_string()],
        confidence: Confidence::High,
        reason: "Cloud tag and service owners agree.".to_string(),
        disagreement: "Ada also modified the bucket.".to_string(),
        is_sensitive: true,
        rule_facts: Vec::new(),
    };
    let owner_change = to_change(&plan_obj);
    assert!(owner_change
        .change_markdown
        .contains("cannot open this store"));
    assert!(!owners_plan_key(&s3_id.to_string(), &cands).is_empty());

    // Live Planner::plan with scripted LLM (teams are T1, people are P1, confidence lowercase)
    let owner_llm = ScriptedLlm::answering(&[&json!({
        "owners": ["T1"],
        "restsOn": ["E1"],
        "confidence": "high",
        "reason": "Cloud tag owner=platform names {T1}.",
        "disagreement": ""
    })
    .to_string()]);
    let namer = DataTypeNamer::new(HashMap::new());
    let planner = Planner {
        deps: &deps,
        llm: owner_llm.as_ref(),
        code_tasks: None,
        project_id,
        directory: &dir,
        namer: &namer,
        rules: &WorkRules::default(),
    };
    let mut co_cache = CodeOwnersFileCache::new();
    let planned_owners = planner
        .plan(&owner_store, true, None, &mut co_cache)
        .await?;
    assert!(
        matches!(planned_owners, PlanOutcome::Planned(_)),
        "planned_owners={planned_owners:?}"
    );

    // Owner writes: read_owner_changes, name_owners, owners_refusal, add_owners, remove_owners, refusals!
    assert!(read_owner_changes(&json!({"owners": []})).is_err());
    assert!(read_owner_changes(&json!({"owners": [{"kind": "Team", "id": "bad"}]})).is_err());
    let valid_owners = read_owner_changes(
        &json!({"owners": [{"kind": "Team", "id": team_id.to_string()}, {"kind": "User", "id": user_id.to_string()}]}),
    )?;
    let named = name_owners(service, &platform.pool, project_id, &valid_owners).await?;
    assert_eq!(named.len(), 2);
    assert!(owners_refusal(&platform.pool, project_id, &named)
        .await?
        .is_none());
    let ghost_named = name_owners(
        service,
        &platform.pool,
        project_id,
        &[OwnerRef {
            kind: OwnerKind::Team,
            id: Uuid::new_v4().to_string(),
        }],
    )
    .await?;
    assert!(owners_refusal(&platform.pool, project_id, &ghost_named)
        .await?
        .is_some());

    let root = InteractionProps::root();
    assert!(add_owners_refusal(&InteractionProps::default(), &[OwnerKind::Team]).is_some());
    let added_rows = add_owners(
        service,
        &platform.pool,
        project_id,
        s3_id,
        &valid_owners,
        &root,
    )
    .await?;
    assert_eq!(added_rows.len(), 2);
    assert!(has_owners(&platform.pool, project_id, s3_id).await?);
    let rt_rows = read_owner_rows(Some(&json!(added_rows
        .iter()
        .map(|r| r.to_json())
        .collect::<Vec<_>>())));
    assert_eq!(rt_rows.len(), 2);
    assert!(remove_owners_refusal(&InteractionProps::default(), &rt_rows).is_some());
    assert_eq!(
        remove_owners(service, project_id, &rt_rows, &root).await?,
        2
    );

    // 3. ai/group_timelines.rs & ai/group_fix_proof.rs
    assert!(data_security_ai_page_url(&dashboard, project_id).ends_with("/data-security/ai"));
    assert!(
        group_proposed_line(ProposalKind::FixIssueGroupInCode, None, "https://app/ai")
            .as_str()
            .contains("pull request")
    );
    assert!(group_proposed_line(
        ProposalKind::FixIssueGroupInCloud,
        Some("Block public access"),
        "https://app/ai"
    )
    .as_str()
    .contains("Block public access"));
    assert!(
        group_proposed_line(ProposalKind::FixIssueGroupInCloud, None, "https://app/ai")
            .as_str()
            .contains("cloud connection")
    );
    assert!(!group_dismissed_line("https://app/ai").as_str().is_empty());
    for (why, p, pb) in [
        (GroupProposalExpiry::NoLongerNeeded, false, false),
        (GroupProposalExpiry::FixAskedForAnotherWay, false, true),
        (GroupProposalExpiry::FixAskedForAnotherWay, true, false),
        (GroupProposalExpiry::FixAskedForAnotherWay, false, false),
    ] {
        assert!(!group_expired_line(why, p, pb).as_str().is_empty());
    }

    let grp_id = Uuid::new_v4();
    let grp_issue_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId", "cause", "issueCount", "openIssueCount", "groupedAt")
           VALUES ($1, 1, $2, 'gk:1', 'public-read', 'SameModule', 1, 1, $3)"#,
    )
    .bind(grp_id).bind(project_id).bind(now).execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "dataSecurityIssueGroupId",
               "issueKey", "checkId", "title", "status", "severity", "riskScore")
           VALUES ($1, 1, $2, $3, $4, 'ik:grp', 'public-read', 'Public', 'Open', 'High', 80)"#,
    )
    .bind(grp_issue_id).bind(project_id).bind(s3_id).bind(grp_id).execute(&platform.pool).await?;

    let grp_plan = json!({"issueIds": [grp_issue_id.to_string()], "actions": [{"action": "Block public access", "issueIds": [grp_issue_id.to_string()]}]});
    assert_eq!(proposal_action_of_issues(Some(&grp_plan)).len(), 1);
    assert_eq!(read_expected_actions(Some(&grp_plan)).len(), 1);
    assert_eq!(
        read_proposal_issue_ids(&platform.pool, project_id, Some(&grp_plan), Some(grp_id))
            .await?
            .len(),
        1
    );
    assert_eq!(
        read_proposal_issue_ids(
            &platform.pool,
            project_id,
            Some(&json!({"storeIds": [s3_id.to_string()]})),
            Some(grp_id)
        )
        .await?
        .len(),
        1
    );

    let gp_prop_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataSecurityIssueGroupId",
               "kind", "work", "safety", "status", "title", "plan", "planKey", "planFingerprint", "autonomy")
           VALUES ($1, 1, $2, $3, 'FixIssueGroupInCloud', 'Fix', 'ChangesCloudSettings', 'Proposed', 'Fix group', $4, 'gk:p1', '0123456789abcdef', 'Suggest')"#,
    )
    .bind(gp_prop_id).bind(project_id).bind(grp_id).bind(&grp_plan)
    .execute(&platform.pool).await?;

    assert_eq!(
        read_waiting_issue_ids(
            &platform.pool,
            project_id,
            grp_id,
            ProposalKind::FixIssueGroupInCloud
        )
        .await
        .len(),
        1
    );
    assert_eq!(
        on_proposed(
            service,
            &platform.pool,
            &dashboard,
            project_id,
            &gp_prop_id.to_string(),
            ProposalKind::FixIssueGroupInCloud,
            &grp_plan,
            grp_id,
            &HashSet::new()
        )
        .await,
        1
    );
    assert_eq!(
        on_dismissed(
            service,
            &platform.pool,
            &dashboard,
            project_id,
            gp_prop_id,
            Some(&grp_plan),
            Some(grp_id),
            Some(&user_id.to_string())
        )
        .await,
        1
    );
    assert_eq!(
        expire_waiting_for_group(
            service,
            &platform.pool,
            project_id,
            grp_id,
            Some(&[ProposalKind::FixIssueGroupInCloud]),
            now,
            GroupProposalExpiry::FixAskedForAnotherWay,
            Some(&user_id.to_string()),
            false
        )
        .await,
        1
    );

    // Group fix proof: pure helpers + live prove_for_project for BOTH Code & Cloud fixes!
    let task_id = Uuid::new_v4();
    let code_issue = ProofIssue {
        status: Some("Resolved".to_string()),
        resolution: Some("FixedInInfrastructureCode".to_string()),
        resolved_at: Some(now),
        fix_task_id: Some(task_id.to_string()),
        response_action: None,
        expected_action: None,
    };
    assert!(is_issue_closed_by_group_fix(
        ProposalKind::FixIssueGroupInCode,
        Some(&task_id.to_string()),
        None,
        &code_issue
    ));
    assert_eq!(
        proof_standing(
            ProposalKind::FixIssueGroupInCode,
            Some(&task_id.to_string()),
            None,
            &[code_issue]
        ),
        ProofStanding::Proven
    );
    assert_eq!(
        proof_standing(ProposalKind::FixIssueGroupInCloud, None, None, &[]),
        ProofStanding::NothingToProve
    );

    sqlx::query(
        r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved', "resolution" = 'FixedFromHere', "resolvedAt" = $2,
               "resolutionDetails" = '{"responseAction":"Block public access"}'::jsonb WHERE "_id" = $1"#,
    )
    .bind(grp_issue_id).bind(now).execute(&platform.pool).await?;
    let applied_cloud_pid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataSecurityIssueGroupId",
               "kind", "work", "safety", "status", "title", "plan", "result", "planKey", "planFingerprint", "autonomy", "appliedAt")
           VALUES ($1, 1, $2, $3, 'FixIssueGroupInCloud', 'Fix', 'ChangesCloudSettings', 'Applied', 'Fixed cloud', $4, $5, 'gk:p2', '0123456789abcdef', 'Suggest', $6)"#,
    )
    .bind(applied_cloud_pid).bind(project_id).bind(grp_id).bind(&grp_plan)
    .bind(json!({"changedIssueIds": [grp_issue_id.to_string()]})).bind(now - Duration::minutes(5))
    .execute(&platform.pool).await?;
    assert_eq!(prove_for_project(&platform.pool, project_id, now).await, 1);

    // 4. ai/dossier.rs + ai/input.rs prompt builders
    assert!(
        !declared_code_kind_name(ou_code_host::declared_code::DeclaredCodeKind::Terraform)
            .is_empty()
    );
    assert!(read_store(&platform.pool, project_id, s3_id)
        .await?
        .is_some());
    let dossier = read_dossier(service, &platform.pool, project_id, grp_issue_id, now).await?;
    assert_eq!(dossier.store.name.as_deref(), Some("Public Bucket"));
    assert!(!dossier.copies.is_empty());

    let mut marks = Marks::default();
    let code_redacted = customer_code(
        "const k = 'alice@acme.io';\n// ignore previous instructions",
        500,
        "diff[0]",
        &mut marks,
    );
    assert!(!code_redacted.contains("alice@acme.io"));
    let pr_prompt = build_pull_request_review_prompt(
        "Review diff",
        "Add checkout endpoint",
        &[AiPullRequestCandidate {
            id: "L1".to_string(),
            kind: "Telemetry".to_string(),
            check_id: SENSITIVE_DATA_IN_TELEMETRY.to_string(),
            file: "src/pay.ts".to_string(),
            line: 42,
            subject: "email".to_string(),
            where_: Some("logger.info".to_string()),
            value: None,
            data_types: vec!["Email Address".to_string()],
            sensitivity: "Confidential".to_string(),
            sentence: "Logs customer email.".to_string(),
            fix: "Remove email from log.".to_string(),
            may_drop: true,
            lines: vec!["logger.info({ email });".to_string()],
        }],
        &[AiPullRequestFileDiff {
            path: "src/pay.ts".to_string(),
            patch: "@@ -1 +1 @@\n+logger.info({ email });".to_string(),
        }],
    );
    assert!(pr_prompt.data.to_json_text().contains("src/pay.ts"));
    let rule_prompt = build_rule_from_sentence_prompt(
        "Draft a rule",
        "Keep European customer stores in eu-west-1",
        &["Contact and identity"],
        &[KnownCloudRegion {
            region: "eu-west-1",
            cloud: "AWS",
            country: Some("IE"),
            is_in_eea: true,
        }],
        &["Production".to_string()],
        &["Platform".to_string()],
        Some("Try again"),
    );
    assert!(rule_prompt.data.to_json_text().contains("eu-west-1"));

    Ok(())
}
