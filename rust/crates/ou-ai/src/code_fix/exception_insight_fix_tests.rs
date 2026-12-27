use std::sync::Arc;

use chrono::Utc;
use ou_base_api::InMemoryAuthResolver;
use ou_code_host::allowance::EVERY_CODE_REPOSITORY;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::ai_rules::RuleFix;
use crate::billing::{AiBilling, RechargeGuard};
use crate::daily_usage::AiDailyUsageCounter;
use crate::external_mcp::toolkit::McpServerAllowance;
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn finding_of(
    insight_type: &str,
    exc_id: Option<Uuid>,
    classification: Option<&str>,
) -> LaneFinding {
    LaneFinding {
        id: Uuid::new_v4(),
        insight_type: insight_type.to_string(),
        status: Some("ActionRequired".to_string()),
        service_name: Some("checkout".to_string()),
        telemetry_service_id: None,
        telemetry_exception_id: exc_id,
        evidence: json!({}),
        fix_ai_run_id: None,
        classification: classification.map(str::to_string),
    }
}

#[tokio::test]
async fn start_exception_fix_covers_all_skip_and_refusal_gates() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&db)));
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
    let code = CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::new("jwt-exc-fix")),
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    );

    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'ExcFixProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("ef-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout', 'checkout')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let work = TelemetryWork {
        investigate: true,
        fix: RuleFix::WithoutAsking,
        wait_minutes: 0,
        llm_provider_id: None,
        investigation_repositories: EVERY_CODE_REPOSITORY,
        mcp_servers: McpServerAllowance::Every,
        investigation_notes: Vec::new(),
        repositories: EVERY_CODE_REPOSITORY.clone(),
        fixing_rule_ids: vec![Uuid::from_u128(77)],
    };

    // 1. Missing exception id -> NoEvidence
    assert_eq!(
        start_exception_fix(
            &code,
            &finding_of("NewException", None, Some("CodeBug")),
            project_id,
            &work
        )
        .await?,
        AutomaticFix::Skipped(FixSkip::NoEvidence)
    );

    // 2. Non-existent exception id -> ExceptionClosed
    assert_eq!(
        start_exception_fix(
            &code,
            &finding_of("NewException", Some(Uuid::new_v4()), Some("CodeBug")),
            project_id,
            &work,
        )
        .await?,
        AutomaticFix::Skipped(FixSkip::ExceptionClosed)
    );

    let seed_exc =
        |resolved: bool, archived: bool, declined: bool, trace: &'static str, fp: &'static str| {
            let pool = pool.clone();
            async move {
                let eid = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "TelemetryException" (
                       "_id", "version", "projectId", "primaryEntityId", "exceptionType", "message",
                       "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt",
                       "isResolved", "isArchived", "aiFixDeclinedAt"
                   ) VALUES ($1, 1, $2, $3, 'TypeError', 'boom', $4, $5, 5, $6, $6, $7, $8, $9)"#,
                )
                .bind(eid)
                .bind(project_id)
                .bind(svc_id)
                .bind(trace)
                .bind(fp)
                .bind(now)
                .bind(resolved)
                .bind(archived)
                .bind(declined.then_some(now))
                .execute(&pool)
                .await?;
                Ok::<Uuid, sqlx::Error>(eid)
            }
        };

    // 3. Resolved / archived -> ExceptionClosed
    let exc_resolved = seed_exc(true, false, false, "at src/a.ts:1:1", "fp-res").await?;
    assert_eq!(
        start_exception_fix(
            &code,
            &finding_of("NewException", Some(exc_resolved), Some("CodeBug")),
            project_id,
            &work
        )
        .await?,
        AutomaticFix::Skipped(FixSkip::ExceptionClosed)
    );
    let exc_archived = seed_exc(false, true, false, "at src/a.ts:1:1", "fp-arc").await?;
    assert_eq!(
        start_exception_fix(
            &code,
            &finding_of("NewException", Some(exc_archived), Some("CodeBug")),
            project_id,
            &work
        )
        .await?,
        AutomaticFix::Skipped(FixSkip::ExceptionClosed)
    );

    // 4. Declined -> Declined
    let exc_declined = seed_exc(false, false, true, "at src/a.ts:1:1", "fp-dec").await?;
    assert_eq!(
        start_exception_fix(
            &code,
            &finding_of("NewException", Some(exc_declined), Some("CodeBug")),
            project_id,
            &work
        )
        .await?,
        AutomaticFix::Skipped(FixSkip::Declined)
    );

    // 5. Missing/unfixable classification -> NoVerdict
    let exc_open = seed_exc(
        false,
        false,
        false,
        "TypeError: boom\n    at charge (src/billing/charge.ts:42:5)",
        "fp-open",
    )
    .await?;
    assert_eq!(
        start_exception_fix(
            &code,
            &finding_of("NewException", Some(exc_open), None),
            project_id,
            &work
        )
        .await?,
        AutomaticFix::Skipped(FixSkip::NoVerdict)
    );

    // 6. Valid classification & own code frame, no connected repository -> NoRepository
    assert_eq!(
        start_exception_fix(
            &code,
            &finding_of("NewException", Some(exc_open), Some("code-fault")),
            project_id,
            &work,
        )
        .await?,
        AutomaticFix::Skipped(FixSkip::NoRepository)
    );

    Ok(())
}
