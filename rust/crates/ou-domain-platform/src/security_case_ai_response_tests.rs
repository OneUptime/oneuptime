use super::*;
use async_trait::async_trait;
use chrono::TimeZone;
use ou_ai::run_queue::QueueingSkip;
use ou_ai::{AiLogRequest, AiLogResponse};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug)]
struct SkipMockLlm {
    code: &'static str,
    blocker: Option<Result<Option<&'static str>, &'static str>>,
}

#[async_trait]
impl ProjectLlm for SkipMockLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("mock llm does not execute".to_string()))
    }

    async fn automatic_work_blocker(
        &self,
        _project_id: Uuid,
        _llm_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, DbError> {
        match self.blocker {
            Some(Ok(v)) => Ok(v),
            Some(Err(msg)) => Err(DbError::Database(msg.to_string())),
            None => Ok(None),
        }
    }

    async fn queueing_must_skip(
        &self,
        _project_id: Uuid,
        _incident_id: Option<Uuid>,
        _alert_id: Option<Uuid>,
    ) -> Option<QueueingSkip> {
        if self.code.is_empty() {
            return None;
        }
        Some(QueueingSkip {
            code: self.code,
            reason: format!("skipped: {}", self.code),
            budget: None,
        })
    }
}

fn make_service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

fn member_with_perms(project_id: Uuid, perms: Vec<UserPermission>) -> InteractionProps {
    let project_str = project_id.to_string();
    let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project_str));
    props.user_tenant_access_permission.insert(
        project_str,
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn seed_case_env(pool: &PgPool) -> TestResult<(Uuid, Uuid, Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "enableAi", "enableAutomaticSecurityCaseResponse", "createdAt", "updatedAt")
           VALUES ($1, 'AI Resp Test', $2, 1, TRUE, TRUE, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("air-{}", project_id.simple()))
    .execute(pool)
    .await?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'New', $3, '#ef4444', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("st-{}", status_id.simple()))
    .execute(pool)
    .await?;

    let prio_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Medium', $3, '#f59e0b', FALSE, 2, NOW(), NOW())"#,
    )
    .bind(prio_id)
    .bind(project_id)
    .bind(format!("pr-{}", prio_id.simple()))
    .execute(pool)
    .await?;

    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "caseNumberWithPrefix",
               "securityCaseStatusId", "securityCasePriorityId", "aiResponseState", "aiTriagedAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'AI Resp Case', 'SEC-101', $3, $4, 'Working', NOW(), NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(prio_id)
    .execute(pool)
    .await?;

    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Brute Force', 'title: Brute Force', TRUE, NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    Ok((project_id, case_id, rule_id, status_id))
}

#[test]
fn pure_helpers_date_comparison_and_step_title_fallbacks() {
    let d1 = Utc
        .with_ymd_and_hms(2026, 6, 15, 0, 1, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let d2 = Utc
        .with_ymd_and_hms(2026, 6, 15, 23, 59, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let d3 = Utc
        .with_ymd_and_hms(2026, 6, 16, 0, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    assert!(is_same_utc_day(d1, d2));
    assert!(!is_same_utc_day(d1, d3));

    assert_eq!(step_title_from_evidence(None, ""), "a step");
    assert_eq!(step_title_from_evidence(None, "step-42"), "step-42");
    assert_eq!(
        step_title_from_evidence(Some(&json!({ "step": { "ruleText": "   " } })), "k1"),
        "k1"
    );
}

#[tokio::test]
async fn start_look_budget_skips_debug_impls_and_due_look_skip_paths() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let service = make_service(&pool);
    let env = EnvSource::from_pairs(Vec::<(&str, &str)>::new());
    let now = Utc::now();
    let (project_id, case_id, _rule_id, _status_id) = seed_case_env(&pool).await?;

    // Exercise Debug impls for HandOffRequest, StartLookRequest, AiActionDecision
    let hand_req = HandOffRequest {
        pool: &pool,
        service: &service,
        project_id,
        case_id,
        reason: "OutOfCredits",
        by_user_id: None,
        ai_name: "OneUptime AI",
        now,
    };
    assert!(format!("{hand_req:?}").contains("HandOffRequest"));

    let budget_llm = SkipMockLlm {
        code: "daily_budget_exhausted",
        blocker: None,
    };
    let start_req = StartLookRequest {
        pool: &pool,
        service: &service,
        env: &env,
        project_llm: Some(&budget_llm),
        project_id,
        case_id,
        ai_name: "OneUptime AI",
        now,
    };
    assert!(format!("{start_req:?}").contains("StartLookRequest"));

    // 1. start_look with daily_budget_exhausted hands off to people (OutOfCredits + ai_handed_off_job!)
    let err = start_look(&start_req, false).await;
    assert_eq!(err, Err(ResponseNotStartedCode::NotEnqueued));
    let state: Option<String> =
        sqlx::query_scalar(r#"SELECT "aiResponseState" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(state.as_deref(), Some("HandedToPeople"));

    // 2. Reset case to Working + aiNextLookAt in past -> start_due_looks with project_daily_limit_reached
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiResponseState" = 'Working', "aiHandOffReason" = NULL, "aiNextLookAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .bind(now - Duration::minutes(2))
    .execute(&pool)
    .await?;
    let limit_llm = SkipMockLlm {
        code: "project_daily_limit_reached",
        blocker: None,
    };
    let started = start_due_looks(&pool, &service, &env, Some(&limit_llm), "OneUptime AI", now)
        .await
        .map_err(|e| format!("start_due_looks failed: {e}"))?;
    assert_eq!(started, 0);

    // 3. start_for_person when an AIRun is already active -> start_look returns Ok(None) -> NotEnqueued
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiResponseState" = 'NotStarted', "aiHandOffReason" = NULL WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount", "handedBackCount", "codeFixRecommendation", "triggeredBySecurityCaseId")
           VALUES ($1, 1, $2, 'SecurityCaseResponse', 'Queued', 0, 0, 'NotRecommended', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .execute(&pool)
    .await?;
    let already = start_look(
        &StartLookRequest {
            pool: &pool,
            service: &service,
            env: &env,
            project_llm: None,
            project_id,
            case_id,
            ai_name: "OneUptime AI",
            now,
        },
        true,
    )
    .await;
    assert_eq!(already, Ok(None));

    // 4. get_not_started_reason with mock ProjectLlm automatic_work_blocker covering all arms + closed pool errors
    for (blocker, expected) in [
        (
            Some(Ok(Some("provider_missing"))),
            Some(ResponseNotStartedCode::ProviderMissing),
        ),
        (
            Some(Ok(Some("insufficient_ai_balance"))),
            Some(ResponseNotStartedCode::InsufficientAiBalance),
        ),
        (
            Some(Ok(Some("project_daily_limit_reached"))),
            Some(ResponseNotStartedCode::ProjectDailyLimitReached),
        ),
        (
            Some(Ok(Some("unknown_blocker"))),
            Some(ResponseNotStartedCode::EligibilityCheckFailed),
        ),
        (
            Some(Err("llm service offline")),
            Some(ResponseNotStartedCode::EligibilityCheckFailed),
        ),
        (Some(Ok(None)), None),
    ] {
        let llm = SkipMockLlm { code: "", blocker };
        assert_eq!(
            get_not_started_reason(&pool, &service, &env, Some(&llm), project_id).await,
            expected
        );
    }

    // Closed pool hits DB error branches in get_not_started_reason, nudge_ai_look_now, hand_to_people, stop_every_case, start_look
    let (_pg2, dead_pool) = ou_testkit::or_skip!(fresh_pool().await?);
    dead_pool.close().await;
    let dead_service = make_service(&dead_pool);
    assert_eq!(
        get_not_started_reason(&dead_pool, &dead_service, &env, None, project_id).await,
        Some(ResponseNotStartedCode::EligibilityCheckFailed)
    );
    nudge_ai_look_now(&dead_pool, project_id, case_id, now).await;
    assert!(hand_to_people(&HandOffRequest {
        pool: &dead_pool,
        service: &dead_service,
        project_id,
        case_id,
        reason: "OutOfCredits",
        by_user_id: None,
        ai_name: "OneUptime AI",
        now,
    })
    .await
    .is_err());
    assert!(
        stop_every_case(&dead_pool, &dead_service, "OneUptime AI", now)
            .await
            .is_err()
    );
    let dead_res = start_look(
        &StartLookRequest {
            pool: &dead_pool,
            service: &dead_service,
            env: &env,
            project_llm: None,
            project_id,
            case_id,
            ai_name: "OneUptime AI",
            now,
        },
        true,
    )
    .await;
    assert_eq!(dead_res, Err(ResponseNotStartedCode::NotEnqueued));

    Ok(())
}

#[tokio::test]
async fn approve_and_decline_cover_existing_task_tick_offer_rollback_and_bad_data() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let service = make_service(&pool);
    let root = InteractionProps::root();
    let now = Utc::now();
    let (project_id, case_id, rule_id, _status_id) = seed_case_env(&pool).await?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'analyst@air.test', 'Analyst', $2, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("an-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Existing UNDONE SecurityCaseTask for step_key -> approve MarkStepDone updates it to isDone=TRUE!
    let existing_task_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseTask" ("_id", "version", "projectId", "securityCaseId", "title", "responseStepKey", "isDone", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Verify source IP', 'step-verify-ip', FALSE, NOW(), NOW())"#,
    )
    .bind(existing_task_id)
    .bind(project_id)
    .bind(case_id)
    .execute(&pool)
    .await?;

    let act_mark = Uuid::new_v4();
    let act_unknown = Uuid::new_v4();
    let act_offer = Uuid::new_v4();
    let act_offer_decline = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" ("_id", "version", "projectId", "securityCaseId", "kind", "status", "reason", "stepKey", "target", "evidence", "detectionRuleId", "createdAt", "updatedAt")
           VALUES
           ($1, 1, $5, $6, 'MarkStepDone', 'Asked', 'AlwaysAsks', 'step-verify-ip', NULL, '{}'::jsonb, NULL, NOW(), NOW()),
           ($2, 1, $5, $6, 'BogusKind', 'Asked', 'AlwaysAsks', NULL, NULL, '{}'::jsonb, NULL, NOW(), NOW()),
           ($3, 1, $5, $6, 'OfferRuleException', 'Asked', 'AlwaysAsks', NULL, '203.0.113.77', '{"entity":{"type":"IP Address","value":"203.0.113.77"}}'::jsonb, $7, NOW(), NOW()),
           ($4, 1, $5, $6, 'OfferRuleException', 'Asked', 'AlwaysAsks', NULL, '203.0.113.78', '{"entity":{"type":"IP Address","value":"203.0.113.78"}}'::jsonb, $7, NOW(), NOW())"#,
    )
    .bind(act_mark)
    .bind(act_unknown)
    .bind(act_offer)
    .bind(act_offer_decline)
    .bind(project_id)
    .bind(case_id)
    .bind(rule_id)
    .execute(&pool)
    .await?;

    let loaded_mark = read_asked_action(&pool, project_id, case_id, act_mark)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let mark_dec = AiActionDecision {
        pool: &pool,
        service: &service,
        project_id,
        case_id,
        action: &loaded_mark,
        decided_by_user_id: Some(user_id),
        ai_name: "OneUptime AI",
        now,
    };
    assert!(format!("{mark_dec:?}").contains("AiActionDecision"));
    approve_action(&mark_dec, &root)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let task_done: bool =
        sqlx::query_scalar(r#"SELECT "isDone" FROM "SecurityCaseTask" WHERE "_id" = $1"#)
            .bind(existing_task_id)
            .fetch_one(&pool)
            .await?;
    assert!(task_done);

    // Second approve on already-Done action hits claim_action_doing rows_affected == 0 -> BadData
    assert!(matches!(
        approve_action(&mark_dec, &root).await,
        Err(AiActionError::BadData(_))
    ));
    // Decline on already-Done action hits decline_action rows_affected == 0 -> BadData
    assert!(matches!(
        decline_action(&mark_dec).await,
        Err(AiActionError::BadData(_))
    ));

    // 2. Unsupported action kind -> BadData
    let loaded_unknown = read_asked_action(&pool, project_id, case_id, act_unknown)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(matches!(
        approve_action(
            &AiActionDecision {
                pool: &pool,
                service: &service,
                project_id,
                case_id,
                action: &loaded_unknown,
                decided_by_user_id: Some(user_id),
                ai_name: "OneUptime AI",
                now,
            },
            &root,
        )
        .await,
        Err(AiActionError::BadData(_))
    ));

    // 3. OfferRuleException: unauthorized caller fails service.create -> rolls status back Doing -> Asked!
    let loaded_offer = read_asked_action(&pool, project_id, case_id, act_offer)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let offer_dec = AiActionDecision {
        pool: &pool,
        service: &service,
        project_id,
        case_id,
        action: &loaded_offer,
        decided_by_user_id: Some(user_id),
        ai_name: "OneUptime AI",
        now,
    };
    let nobody = member_with_perms(project_id, Vec::new());
    let denied = approve_action(&offer_dec, &nobody).await;
    assert!(matches!(denied, Err(AiActionError::NotAuthorized(_))));
    let rolled_back_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityCaseAiAction" WHERE "_id" = $1"#)
            .bind(act_offer)
            .fetch_one(&pool)
            .await?;
    assert_eq!(rolled_back_status, "Asked");

    // Now approve the rolled-back OfferRuleException as root -> succeeds and creates DetectionRuleException!
    approve_action(&offer_dec, &root)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let exc_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DetectionRuleException" WHERE "projectId" = $1 AND "detectionRuleId" = $2"#,
    )
    .bind(project_id)
    .bind(rule_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exc_count, 1);

    // 4. Decline OfferRuleException returns early Ok(()) without feed item
    let loaded_offer_dec = read_asked_action(&pool, project_id, case_id, act_offer_decline)
        .await
        .map_err(|e| format!("{e:?}"))?;
    decline_action(&AiActionDecision {
        pool: &pool,
        service: &service,
        project_id,
        case_id,
        action: &loaded_offer_dec,
        decided_by_user_id: Some(user_id),
        ai_name: "OneUptime AI",
        now,
    })
    .await
    .map_err(|e| format!("{e:?}"))?;

    Ok(())
}

/// The row a hand-off leaves on OneUptime AI's log of the case is in the audit log, once, as its
/// other rows are.
#[tokio::test]
async fn a_hand_off_is_in_the_audit_log_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project_id, case_id, _, _) = seed_case_env(&pool).await?;
    let audit_log = Arc::new(RecordingAuditEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            audit_emitter: Some(audit_log.clone()),
            ..PgServiceConfig::default()
        },
    );
    let hand_off = HandOffRequest {
        pool: &pool,
        service: &service,
        project_id,
        case_id,
        reason: "TakenOver",
        by_user_id: None,
        ai_name: "OneUptime AI",
        now: Utc::now(),
    };
    assert!(hand_to_people(&hand_off).await?);
    assert!(!hand_to_people(&hand_off).await?);

    let row: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCaseAiAction" WHERE "securityCaseId" = $1 AND "kind" = 'HandToPeople'"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    let recorded: Vec<(String, String)> = (audit_log.events().into_iter())
        .filter(|event| event.table_name == "SecurityCaseAiAction")
        .map(|event| (event.operation, event.record_id))
        .collect();
    assert_eq!(recorded, vec![("create".to_string(), row.to_string())]);
    Ok(())
}
