//! Behavioral unit, router, and live-PostgreSQL tests covering `unified_approval/mod.rs`.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use chrono::{Duration, Utc};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{
    DatabaseRequestType, DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use tower::ServiceExt;
use uuid::Uuid;

use super::*;
use crate::llm::{LLMProviderConfig, LlmType};
use crate::pipelines::AiState;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn test_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: None,
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

fn member_props(project_id: &str, user_id: &str, permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_ascii_lowercase(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|perm| UserPermission {
                    permission: (*perm).to_string(),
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

struct MockApprovalSource {
    engine: UnifiedApprovalEngine,
    items: Vec<UnifiedApprovalItem>,
    fail_list: Option<String>,
}

#[async_trait]
impl ApprovalSource for MockApprovalSource {
    fn engine(&self) -> UnifiedApprovalEngine {
        self.engine
    }

    async fn list_pending(
        &self,
        _context: &ApprovalContext,
        _limit: usize,
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        if let Some(err) = &self.fail_list {
            return Err(ApprovalError::bad_data(err.clone()));
        }
        Ok(self.items.clone())
    }

    async fn find(
        &self,
        _context: &ApprovalContext,
        source_record_id: &str,
    ) -> Result<Option<UnifiedApprovalItem>, ApprovalError> {
        Ok(self
            .items
            .iter()
            .find(|item| item.source_record_id == source_record_id)
            .cloned())
    }

    async fn decide(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
        current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        let status = match request.action {
            UnifiedApprovalDecisionAction::Approve => UnifiedApprovalStatus::Approved,
            UnifiedApprovalDecisionAction::Dismiss => UnifiedApprovalStatus::Dismissed,
        };
        let mut result = UnifiedApprovalDecisionResult::new(
            self.engine,
            source_record_id,
            request,
            context,
            status,
            format!("Decided {}", current.title),
        );
        result.received_approvals = 1;
        result.engine_result = Some(json!({ "ok": true }));
        Ok(result)
    }
}

#[tokio::test]
async fn covers_error_enum_types_helpers_and_eligibility_branches() -> TestResult {
    // ApprovalError Display, From<DbError>, From<AiError>, IntoResponse
    let not_auth_err = ApprovalError::from(DbError::NotAuthorized("denied".to_string()));
    assert_eq!(not_auth_err.to_string(), "denied");
    let not_auth_resp = not_auth_err.into_response();
    assert_eq!(not_auth_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let db_bad = ApprovalError::from(DbError::BadData("bad input".to_string()));
    assert!(db_bad.to_string().contains("bad input"));
    assert_eq!(db_bad.into_response().status(), StatusCode::BAD_REQUEST);

    let ai_not_found = ApprovalError::not_found("missing");
    assert_eq!(ai_not_found.into_response().status(), StatusCode::NOT_FOUND);

    // Labels, Display, Status & Risk as_str
    for engine in UnifiedApprovalEngine::ALL {
        assert!(!engine.label().is_empty());
        assert_eq!(engine.to_string(), engine.as_str());
        assert_eq!(UnifiedApprovalEngine::parse(engine.as_str()), Some(engine));
    }
    assert_eq!(UnifiedApprovalStatus::Pending.as_str(), "Pending");
    assert_eq!(
        UnifiedApprovalStatus::AwaitingSecondApproval.as_str(),
        "AwaitingSecondApproval"
    );
    assert_eq!(UnifiedApprovalStatus::Approved.as_str(), "Approved");
    assert_eq!(UnifiedApprovalStatus::Dismissed.as_str(), "Dismissed");
    assert_eq!(UnifiedApprovalStatus::Expired.as_str(), "Expired");
    for risk in UnifiedApprovalRiskLevel::ALL {
        assert_eq!(UnifiedApprovalRiskLevel::parse(risk.as_str()), Some(risk));
    }

    // clean_reason
    assert_eq!(clean_reason(None), None);
    assert_eq!(clean_reason(Some("   ")), None);
    assert_eq!(
        clean_reason(Some("  looks good  ")),
        Some("looks good".to_string())
    );
    let huge = "x".repeat(UNIFIED_APPROVAL_MAX_REASON_LENGTH + 50);
    assert_eq!(
        clean_reason(Some(&huge)).map(|s| s.chars().count()),
        Some(UNIFIED_APPROVAL_MAX_REASON_LENGTH)
    );

    // ApprovalContext::holds_table_permission & UnservedApprovals
    let now = Utc::now();
    let project_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let root_ctx = ApprovalContext::new(&project_id, &user_id, &InteractionProps::root(), now);
    assert!(root_ctx.holds_table_permission("Incident", DatabaseRequestType::Read));

    let member_ctx = ApprovalContext::new(
        &project_id,
        &user_id,
        &member_props(&project_id, &user_id, &["ProjectOwner"]),
        now,
    );
    assert!(!member_ctx.holds_table_permission("NonExistentTableXYZ", DatabaseRequestType::Read));
    assert!(member_ctx.holds_table_permission("Incident", DatabaseRequestType::Read));

    let unserved = UnservedApprovals::new(
        UnifiedApprovalEngine::Workflow,
        "cannot list",
        "cannot decide",
    );
    assert_eq!(unserved.engine(), UnifiedApprovalEngine::Workflow);
    assert!(unserved.list_pending(&member_ctx, 10).await.is_err());
    assert!(unserved.find(&member_ctx, "id1").await.is_err());
    let dummy_item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::Workflow,
        "id1",
        &project_id,
        "Workflow approval".to_string(),
        now,
    );
    let dummy_req = UnifiedApprovalDecisionRequest {
        action: UnifiedApprovalDecisionAction::Approve,
        plan_fingerprint: None,
        reason: None,
        expected_approval_step: None,
        targets: None,
        tool_decisions: None,
        from: None,
    };
    assert!(unserved
        .decide(&member_ctx, "id1", &dummy_req, &dummy_item)
        .await
        .is_err());

    // Serialization of item with expires_at Some and None (iso_if_set)
    let mut item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::AutoRemediation,
        "rec-1",
        &project_id,
        "Restart worker".to_string(),
        now,
    );
    item.expires_at = Some(now + Duration::minutes(30));
    let serialized = serde_json::to_value(&item)?;
    assert!(serialized["expiresAt"].is_string());

    // evaluate_approval_eligibility: every refusal code + Eligible
    let check = |item: &UnifiedApprovalItem,
                 actor: Option<&str>,
                 action: UnifiedApprovalDecisionAction,
                 fp: Option<&str>,
                 reason: Option<&str>,
                 enforce_dismiss: bool,
                 has_perm: Option<bool>,
                 missing_perm: Option<&str>| {
        evaluate_approval_eligibility(&EligibilityInput {
            item,
            actor_user_id: actor,
            action,
            provided_plan_fingerprint: fp,
            provided_reason: reason,
            enforce_dismiss_reason: enforce_dismiss,
            has_permission: has_perm,
            missing_permission_reason: missing_perm,
            now,
        })
    };

    // MissingActor
    let r = check(
        &item,
        None,
        UnifiedApprovalDecisionAction::Approve,
        None,
        None,
        false,
        None,
        None,
    );
    assert!(!r.is_eligible());
    assert!(matches!(
        r,
        Eligibility::Ineligible {
            code: UnifiedApprovalIneligibilityCode::MissingActor,
            ..
        }
    ));

    // MissingPermission (custom & default)
    let r = check(
        &item,
        Some(&user_id),
        UnifiedApprovalDecisionAction::Approve,
        None,
        None,
        false,
        Some(false),
        Some("Custom missing permission"),
    );
    assert_eq!(r.reason(), Some("Custom missing permission"));
    let r_def = check(
        &item,
        Some(&user_id),
        UnifiedApprovalDecisionAction::Approve,
        None,
        None,
        false,
        Some(false),
        None,
    );
    assert!(matches!(
        r_def,
        Eligibility::Ineligible {
            code: UnifiedApprovalIneligibilityCode::MissingPermission,
            ..
        }
    ));

    // Expired
    let mut expired_item = item.clone();
    expired_item.expires_at = Some(now - Duration::seconds(1));
    assert!(matches!(
        check(
            &expired_item,
            Some(&user_id),
            UnifiedApprovalDecisionAction::Approve,
            None,
            None,
            false,
            Some(true),
            None
        ),
        Eligibility::Ineligible {
            code: UnifiedApprovalIneligibilityCode::Expired,
            ..
        }
    ));

    // NotActionableStatus
    let mut approved_item = item.clone();
    approved_item.status = UnifiedApprovalStatus::Approved;
    assert!(matches!(
        check(
            &approved_item,
            Some(&user_id),
            UnifiedApprovalDecisionAction::Approve,
            None,
            None,
            false,
            Some(true),
            None
        ),
        Eligibility::Ineligible {
            code: UnifiedApprovalIneligibilityCode::NotActionableStatus,
            ..
        }
    ));

    // SelfApprovalForbidden (Approve & Dismiss)
    let mut sod_item = item.clone();
    sod_item.requested_by_user_id = Some(user_id.clone());
    sod_item.enforce_separation_of_duties = true;
    sod_item.separation_of_duties_applies_to_dismiss = true;
    assert!(matches!(
        check(
            &sod_item,
            Some(&user_id),
            UnifiedApprovalDecisionAction::Approve,
            None,
            None,
            false,
            Some(true),
            None
        ),
        Eligibility::Ineligible {
            code: UnifiedApprovalIneligibilityCode::SelfApprovalForbidden,
            ..
        }
    ));
    let sod_dismiss = check(
        &sod_item,
        Some(&user_id),
        UnifiedApprovalDecisionAction::Dismiss,
        None,
        Some("no"),
        true,
        Some(true),
        None,
    );
    assert!(sod_dismiss
        .reason()
        .unwrap_or_default()
        .contains("approve or dismiss"));

    // AlreadyApprovedByUser (single & multi-approver)
    let mut already = item.clone();
    already.approver_user_ids = vec![user_id.clone()];
    already.required_approvals = 1;
    let r1 = check(
        &already,
        Some(&user_id),
        UnifiedApprovalDecisionAction::Approve,
        None,
        None,
        false,
        Some(true),
        None,
    );
    assert!(r1
        .reason()
        .unwrap_or_default()
        .contains("already approved this item."));
    already.required_approvals = 2;
    let r2 = check(
        &already,
        Some(&user_id),
        UnifiedApprovalDecisionAction::Approve,
        None,
        None,
        false,
        Some(true),
        None,
    );
    assert!(r2
        .reason()
        .unwrap_or_default()
        .contains("remaining approval"));

    // FingerprintMismatch & FingerprintRequired
    let mut fp_item = item.clone();
    fp_item.plan_fingerprint = Some("abcdef0123456789".to_string());
    fp_item.requires_plan_fingerprint = true;
    assert!(matches!(
        check(
            &fp_item,
            Some(&user_id),
            UnifiedApprovalDecisionAction::Approve,
            Some("wrong"),
            None,
            false,
            Some(true),
            None
        ),
        Eligibility::Ineligible {
            code: UnifiedApprovalIneligibilityCode::FingerprintMismatch,
            ..
        }
    ));
    assert!(matches!(
        check(
            &fp_item,
            Some(&user_id),
            UnifiedApprovalDecisionAction::Approve,
            None,
            None,
            false,
            Some(true),
            None
        ),
        Eligibility::Ineligible {
            code: UnifiedApprovalIneligibilityCode::FingerprintRequired,
            ..
        }
    ));

    // DismissReasonRequired
    let mut dismiss_item = item.clone();
    dismiss_item.requires_dismiss_reason = true;
    assert!(matches!(
        check(
            &dismiss_item,
            Some(&user_id),
            UnifiedApprovalDecisionAction::Dismiss,
            None,
            Some("  "),
            true,
            Some(true),
            None
        ),
        Eligibility::Ineligible {
            code: UnifiedApprovalIneligibilityCode::DismissReasonRequired,
            ..
        }
    ));

    // Eligible + set_eligibility
    let eligible = check(
        &fp_item,
        Some(&user_id),
        UnifiedApprovalDecisionAction::Approve,
        Some("abcdef0123456789"),
        None,
        false,
        Some(true),
        None,
    );
    assert!(eligible.is_eligible());
    assert_eq!(eligible.reason(), None);

    item.set_eligibility(&member_ctx, Some(true), None);
    assert!(item.can_current_user_approve);
    assert_eq!(item.cannot_approve_reason, None);

    // Sorting tie-breakers (two expiring soon, AwaitingSecondApproval, identical created_at)
    let mut a = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::Workflow,
        "a",
        &project_id,
        "A".to_string(),
        now,
    );
    a.can_current_user_approve = true;
    a.expires_at = Some(now + Duration::minutes(20));
    let mut b = a.clone();
    b.id = build_unified_approval_id(UnifiedApprovalEngine::Workflow, "b");
    b.source_record_id = "b".to_string();
    b.expires_at = Some(now + Duration::minutes(10));
    let mut c = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::Workflow,
        "c",
        &project_id,
        "C".to_string(),
        now,
    );
    c.can_current_user_approve = true;
    c.status = UnifiedApprovalStatus::AwaitingSecondApproval;
    let mut d = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::Workflow,
        "d",
        &project_id,
        "D".to_string(),
        now,
    );
    d.can_current_user_approve = true;
    let mut list = vec![d, c, a, b];
    sort_unified_approval_items(&mut list, now);
    let ids: Vec<&str> = list.iter().map(|i| i.source_record_id.as_str()).collect();
    assert_eq!(ids, vec!["b", "a", "c", "d"]);

    // js_number edge cases via clamp_unified_approval_limit
    assert_eq!(clamp_unified_approval_limit(&json!(true)), 1);
    assert_eq!(clamp_unified_approval_limit(&json!(false)), 100);
    assert_eq!(clamp_unified_approval_limit(&json!(null)), 100);
    assert_eq!(clamp_unified_approval_limit(&json!("")), 100);
    assert_eq!(clamp_unified_approval_limit(&json!([])), 100);
    assert_eq!(clamp_unified_approval_limit(&json!(["15"])), 15);
    assert_eq!(clamp_unified_approval_limit(&json!([null])), 100);
    assert_eq!(clamp_unified_approval_limit(&json!([9])), 9);
    assert_eq!(clamp_unified_approval_limit(&json!([1, 2])), 100);
    assert_eq!(clamp_unified_approval_limit(&json!({"a": 1})), 100);

    // parse_unified_approval_list_options edge cases
    let mut opts = Map::new();
    opts.insert("engines".to_string(), json!(123));
    opts.insert("riskLevels".to_string(), json!("UnknownRisk"));
    assert!(parse_unified_approval_list_options(&opts).is_err());

    let mut opts_ok = Map::new();
    opts_ok.insert("onlyActionableByCurrentUser".to_string(), json!(false));
    opts_ok.insert("limit".to_string(), json!(25));
    let parsed = parse_unified_approval_list_options(&opts_ok)?;
    assert_eq!(parsed.only_actionable_by_current_user, Some(false));
    assert_eq!(parsed.limit, Some(25));

    let mut opts_str_bool = Map::new();
    opts_str_bool.insert("onlyActionableByCurrentUser".to_string(), json!("0"));
    assert_eq!(
        parse_unified_approval_list_options(&opts_str_bool)?.only_actionable_by_current_user,
        Some(false)
    );
    opts_str_bool.insert("onlyActionableByCurrentUser".to_string(), json!("nope"));
    assert_eq!(
        parse_unified_approval_list_options(&opts_str_bool)?.only_actionable_by_current_user,
        None
    );
    opts_str_bool.insert("onlyActionableByCurrentUser".to_string(), json!(99));
    assert_eq!(
        parse_unified_approval_list_options(&opts_str_bool)?.only_actionable_by_current_user,
        None
    );

    // row_time, row_text, private_record_refusal
    let mut row = Map::new();
    row.insert("at".to_string(), json!("2026-12-10T10:00:00Z"));
    row.insert("badAt".to_string(), json!("not-a-date"));
    row.insert("txt".to_string(), json!("  hello  "));
    row.insert("empty".to_string(), json!("   "));
    assert!(row_time(&row, "at").is_some());
    assert!(row_time(&row, "badAt").is_none());
    assert_eq!(row_text(&row, "txt"), Some("hello".to_string()));
    assert_eq!(row_text(&row, "empty"), None);
    assert!(private_record_refusal("approve", "Incident").contains("This incident is private"));
    assert!(private_record_refusal("approve", "Alert").contains("This alert is private"));
    assert!(private_record_refusal("approve", "Other").contains("This record is private"));

    Ok(())
}

#[test]
fn covers_parse_unified_approval_decision_body_and_query_helpers() -> TestResult {
    let parse_obj = |val: Value| match val {
        Value::Object(map) => parse_unified_approval_decision_body(&map),
        _ => Err(AiError::BadData("expected object".to_string())),
    };

    // Missing/invalid engine, sourceRecordId, action
    assert!(parse_obj(json!({})).is_err());
    assert!(parse_obj(json!({ "engine": "Bogus" })).is_err());
    assert!(parse_obj(json!({ "engine": "Workflow", "sourceRecordId": "  " })).is_err());
    assert!(
        parse_obj(json!({ "engine": "Workflow", "sourceRecordId": "1", "action": "Nope" }))
            .is_err()
    );

    // Non-string optional text fields
    assert!(parse_obj(json!({ "engine": "Workflow", "sourceRecordId": "1", "action": "Approve", "planFingerprint": 42 })).is_err());
    assert!(parse_obj(
        json!({ "engine": "Workflow", "sourceRecordId": "1", "action": "Approve", "reason": 42 })
    )
    .is_err());
    assert!(parse_obj(json!({ "engine": "Workflow", "sourceRecordId": "1", "action": "Approve", "expectedApprovalStep": true })).is_err());

    // Invalid targets
    assert!(parse_obj(json!({ "engine": "Workflow", "sourceRecordId": "1", "action": "Approve", "targets": "pod-1" })).is_err());
    assert!(parse_obj(json!({ "engine": "Workflow", "sourceRecordId": "1", "action": "Approve", "targets": [123] })).is_err());

    // Invalid toolDecisions
    assert!(parse_obj(json!({ "engine": "AskAi", "sourceRecordId": "1", "action": "Approve", "toolDecisions": "nope" })).is_err());
    assert!(parse_obj(json!({ "engine": "AskAi", "sourceRecordId": "1", "action": "Approve", "toolDecisions": [123] })).is_err());
    assert!(parse_obj(json!({ "engine": "AskAi", "sourceRecordId": "1", "action": "Approve", "toolDecisions": [{ "toolCallId": "", "approved": true }] })).is_err());
    assert!(parse_obj(json!({ "engine": "AskAi", "sourceRecordId": "1", "action": "Approve", "toolDecisions": [{ "toolCallId": "tc1", "approved": "yes" }] })).is_err());

    // Invalid workspace source `from`
    assert!(parse_obj(json!({ "engine": "Workflow", "sourceRecordId": "1", "action": "Approve", "from": "Discord" })).is_err());
    assert!(parse_obj(
        json!({ "engine": "Workflow", "sourceRecordId": "1", "action": "Approve", "from": 99 })
    )
    .is_err());

    // Valid complete payload
    let (engine, id, req) = parse_obj(json!({
        "engine": "AskAi",
        "sourceRecordId": " rec-42 ",
        "action": "Dismiss",
        "planFingerprint": " deadbeef ",
        "reason": "Too risky",
        "expectedApprovalStep": "First",
        "targets": ["pod-a", "pod-b"],
        "toolDecisions": [{ "toolCallId": " tc-1 ", "approved": false }],
        "from": "Slack"
    }))?;
    assert_eq!(engine, UnifiedApprovalEngine::AskAi);
    assert_eq!(id, "rec-42");
    assert_eq!(req.action, UnifiedApprovalDecisionAction::Dismiss);
    assert_eq!(req.plan_fingerprint.as_deref(), Some("deadbeef"));
    assert_eq!(req.reason.as_deref(), Some("Too risky"));
    assert_eq!(req.expected_approval_step.as_deref(), Some("First"));
    assert_eq!(
        req.targets,
        Some(vec!["pod-a".to_string(), "pod-b".to_string()])
    );
    assert_eq!(
        req.tool_decisions,
        Some(vec![UnifiedApprovalToolDecision {
            tool_call_id: "tc-1".to_string(),
            approved: false
        }])
    );
    assert_eq!(req.from.as_deref(), Some("Slack"));

    // query_map with single, pair, and triple keys
    let q = query_map(Some(
        "engines=Workflow&engines=AskAi&engines=PublicNote&limit=5",
    ));
    assert_eq!(q.get("limit"), Some(&json!("5")));
    assert_eq!(
        q.get("engines"),
        Some(&json!(["Workflow", "AskAi", "PublicNote"]))
    );

    // object_body
    assert!(object_body(None).is_empty());
    assert!(object_body(Some(Json(json!([1, 2])))).is_empty());
    assert_eq!(
        object_body(Some(Json(json!({"k": "v"})))).get("k"),
        Some(&json!("v"))
    );

    // authenticated_member_context error branches
    let now = Utc::now();
    let no_user = InteractionProps::default();
    assert!(authenticated_member_context(&no_user, now).is_err());
    let no_tenant = InteractionProps {
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    assert!(authenticated_member_context(&no_tenant, now).is_err());
    let non_member = InteractionProps {
        user_id: Some(Uuid::new_v4().to_string()),
        tenant_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    assert!(authenticated_member_context(&non_member, now).is_err());

    Ok(())
}

#[tokio::test]
async fn covers_inbox_service_router_and_live_private_record_check() -> TestResult {
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let now = Utc::now();

    let mut active = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::AutoRemediation,
        "rec-active",
        &project_id.to_string(),
        "Scale workers".to_string(),
        now - Duration::minutes(5),
    );
    active.risk_level = UnifiedApprovalRiskLevel::High;
    active.can_current_user_approve = true;

    let mut expired = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::AutoRemediation,
        "rec-expired",
        &project_id.to_string(),
        "Old restart".to_string(),
        now - Duration::hours(2),
    );
    expired.expires_at = Some(now - Duration::minutes(1));
    expired.can_current_user_approve = true;

    let foreign = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::AutoRemediation,
        "rec-foreign",
        &other_project_id.to_string(),
        "Other tenant item".to_string(),
        now,
    );

    let dup = active.clone();

    let auth = Arc::new(InMemoryAuthResolver::new("approval-test-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let ai = Arc::new(AiState::new(test_provider()).with_auth_resolver(auth));
    let state = Arc::new(
        UnifiedApprovalState::new(ai)
            .with_source(Arc::new(MockApprovalSource {
                engine: UnifiedApprovalEngine::AutoRemediation,
                items: vec![active.clone()],
                fail_list: None,
            }))
            // Replace AutoRemediation with full test fixture set
            .with_source(Arc::new(MockApprovalSource {
                engine: UnifiedApprovalEngine::AutoRemediation,
                items: vec![active, dup, expired, foreign],
                fail_list: None,
            }))
            .with_source(Arc::new(MockApprovalSource {
                engine: UnifiedApprovalEngine::Workflow,
                items: Vec::new(),
                fail_list: Some("workflow DB offline".to_string()),
            })),
    );
    assert!(format!("{state:?}").contains("UnifiedApprovalState"));
    assert_eq!(
        state.engines(),
        vec![
            UnifiedApprovalEngine::AutoRemediation,
            UnifiedApprovalEngine::Workflow
        ]
    );

    // Direct list_pending_approvals with filters + unregistered engine
    let ctx = ApprovalContext::new(
        &project_id.to_string(),
        &user_id.to_string(),
        &member_props(
            &project_id.to_string(),
            &user_id.to_string(),
            &["ProjectOwner"],
        ),
        now,
    );
    let listed = state
        .list_pending_approvals(
            &ctx,
            &UnifiedApprovalListOptions {
                engines: Some(vec![
                    UnifiedApprovalEngine::AutoRemediation,
                    UnifiedApprovalEngine::Workflow,
                    UnifiedApprovalEngine::PublicNote,
                ]),
                risk_levels: Some(vec![
                    UnifiedApprovalRiskLevel::High,
                    UnifiedApprovalRiskLevel::Low,
                ]),
                subject_id: None,
                only_actionable_by_current_user: Some(true),
                limit: Some(10),
            },
        )
        .await;
    assert_eq!(listed.total_count, 1);
    assert_eq!(listed.items[0].source_record_id, "rec-active");
    assert_eq!(listed.degraded_engines.len(), 1);
    assert_eq!(
        listed.degraded_engines[0].engine,
        UnifiedApprovalEngine::Workflow
    );

    // decide_approval error paths: unregistered engine, missing record, expired item
    let approve_req = UnifiedApprovalDecisionRequest {
        action: UnifiedApprovalDecisionAction::Approve,
        plan_fingerprint: None,
        reason: None,
        expected_approval_step: None,
        targets: None,
        tool_decisions: None,
        from: None,
    };
    assert!(state
        .decide_approval(&ctx, UnifiedApprovalEngine::PublicNote, "x", &approve_req)
        .await
        .is_err());
    assert!(state
        .decide_approval(
            &ctx,
            UnifiedApprovalEngine::AutoRemediation,
            "rec-foreign",
            &approve_req
        )
        .await
        .is_err());
    assert!(state
        .decide_approval(
            &ctx,
            UnifiedApprovalEngine::AutoRemediation,
            "rec-expired",
            &approve_req
        )
        .await
        .is_err());
    // MissingActor branch inside decide_approval -> 422 NotAuthorized
    let mut empty_actor_ctx = ctx.clone();
    empty_actor_ctx.user_id = String::new();
    let missing_actor = state
        .decide_approval(
            &empty_actor_ctx,
            UnifiedApprovalEngine::AutoRemediation,
            "rec-active",
            &approve_req,
        )
        .await;
    assert!(matches!(
        missing_actor,
        Err(ApprovalError::NotAuthorized(_))
    ));

    // Router endpoints: GET /api/unified-approval/pending, POST /list, POST /decide
    let app = build_unified_approval_router(Arc::clone(&state));
    let auth_header = format!("Bearer {token}");

    let pending_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/unified-approval/pending?limit=5&engines=AutoRemediation&engines=Workflow")
                .header("authorization", &auth_header)
                .header("tenantid", project_id.to_string())
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(pending_resp.status(), StatusCode::OK);
    let pending_json: Value =
        serde_json::from_slice(&to_bytes(pending_resp.into_body(), 1024 * 1024).await?)?;
    // Both active and expired (marked Expired) appear when onlyActionableByCurrentUser is unset
    assert_eq!(pending_json["totalCount"], 2);
    assert_eq!(pending_json["degradedEngines"][0]["engine"], "Workflow");

    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/unified-approval/list")
                .header("authorization", &auth_header)
                .header("tenantid", project_id.to_string())
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "onlyActionableByCurrentUser": true }).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: Value =
        serde_json::from_slice(&to_bytes(list_resp.into_body(), 1024 * 1024).await?)?;
    assert_eq!(list_json["totalCount"], 1);

    let decide_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/unified-approval/decide")
                .header("authorization", &auth_header)
                .header("tenantid", project_id.to_string())
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "engine": "AutoRemediation",
                        "sourceRecordId": "rec-active",
                        "action": "Approve"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(decide_resp.status(), StatusCode::OK);
    let decide_json: Value =
        serde_json::from_slice(&to_bytes(decide_resp.into_body(), 1024 * 1024).await?)?;
    assert_eq!(decide_json["status"], "Approved");

    // Unauthenticated call -> 401
    let unauth = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/unified-approval/pending")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Live PostgreSQL check for reaches_private_record
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let live_project = Uuid::new_v4();
    let live_user = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let pub_incident = Uuid::new_v4();
    let priv_incident = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Approval Test', $2)"#,
    )
    .bind(live_project)
    .bind(format!("approval-test-{}", live_project.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "order", "color", "isArchived")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', 1, '#000000', FALSE)"#,
    )
    .bind(state_id)
    .bind(live_project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Sev2', 'sev2', 2, '#ff0000')"#,
    )
    .bind(sev_id)
    .bind(live_project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
               "incidentSeverityId", "isPrivate", "declaredAt",
               "isOwnerNotifiedOfResourceCreation", "isScopedToStatusPages",
               "linkedAlertCount", "pauseMonitoring"
           )
           VALUES ($1, 1, $2, 'Public incident', 'pub-inc', $3, $4, FALSE, NOW(), FALSE, FALSE, 0, FALSE),
                  ($5, 1, $2, 'Private incident', 'priv-inc', $3, $4, TRUE, NOW(), FALSE, FALSE, 0, FALSE)"#,
    )
    .bind(pub_incident)
    .bind(live_project)
    .bind(state_id)
    .bind(sev_id)
    .bind(priv_incident)
    .execute(&pool)
    .await?;

    let root_live = ApprovalContext::new(
        &live_project.to_string(),
        &live_user.to_string(),
        &InteractionProps::root(),
        now,
    );
    assert!(
        reaches_private_record(
            &db,
            &root_live,
            "Incident",
            priv_incident,
            &[DatabaseRequestType::Create]
        )
        .await?
    );

    let member_live = ApprovalContext::new(
        &live_project.to_string(),
        &live_user.to_string(),
        &member_props(
            &live_project.to_string(),
            &live_user.to_string(),
            &["CreateRunbookExecution"],
        ),
        now,
    );
    // Non-privacy table returns true immediately
    assert!(
        reaches_private_record(
            &db,
            &member_live,
            "Project",
            live_project,
            &[DatabaseRequestType::Create]
        )
        .await?
    );
    // Public incident is reachable
    assert!(
        reaches_private_record(
            &db,
            &member_live,
            "Incident",
            pub_incident,
            &[DatabaseRequestType::Create]
        )
        .await?
    );
    // Private incident is NOT reachable for a non-owner member
    assert!(
        !reaches_private_record(
            &db,
            &member_live,
            "Incident",
            priv_incident,
            &[DatabaseRequestType::Create]
        )
        .await?
    );

    Ok(())
}
