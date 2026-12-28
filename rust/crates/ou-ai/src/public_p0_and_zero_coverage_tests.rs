use std::sync::Arc;

use chrono::Utc;
use ou_base_api::InMemoryAuthResolver;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use crate::ask_ai::store::AskAiStore;
use crate::auto_remediation::stranded::StrandedReport;
use crate::billing::{AiBilling, RechargeGuard};
use crate::change_impact::ChangeImpactVerdict;
use crate::code_fix::fix_production::verifier::FixProductionVerifier;
use crate::code_fix::span_tree::PerformanceFindingType;
use crate::code_task::stack_repository::IndexedFiles;
use crate::code_task::CodeTaskApiState;
use crate::daily_usage::AiDailyUsageCounter;
use crate::governance::normalize_cap;
use crate::insight_scan::trace_insight::TraceInsightKind;
use crate::insights_api::llm_connection_provider_title;
use crate::investigation_card::{latest_posted_report, SubjectKind};
use crate::report_text::{extract_root_cause_section, report_summary};
use crate::store::pg::PgAiStore;
use crate::telemetry_ai::text::similar_message_text;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn covers_public_p0_and_zero_hit_pure_helpers() {
    // P0 insights_api::llm_connection_provider_title (all 8 known + unknown)
    for (raw, expected) in [
        ("openai", Some("OpenAI")),
        ("Anthropic", Some("Anthropic")),
        ("azure-openai", Some("Azure OpenAI and Microsoft Foundry")),
        ("aws-bedrock", Some("Amazon Bedrock")),
        ("google-vertex-ai", Some("Google Vertex AI")),
        ("cursor", Some("Cursor")),
        ("claude-enterprise", Some("Claude Enterprise")),
        ("microsoft-365-copilot", Some("Microsoft 365 Copilot")),
        ("unknown-vendor", None),
    ] {
        assert_eq!(llm_connection_provider_title(raw), expected, "{raw}");
    }

    // P0 report_text::extract_root_cause_section & report_summary (flatten_summary markdown paths)
    assert_eq!(extract_root_cause_section("   "), None);
    let md = "## Most likely root cause\n\nSee [checkout service](https://example.test/svc) where ~~legacy~~ _broken_ `retry_loop` and *db_pool* failed (`foo_bar`).\n\n## Evidence\n\nChecked logs.\n";
    let rc = extract_root_cause_section(md);
    assert!(rc
        .as_deref()
        .is_some_and(|s| s.contains("checkout service")));
    let summary = report_summary(md);
    assert!(summary
        .as_deref()
        .is_some_and(|s| s.contains("checkout service")));
    assert!(summary.as_deref().is_some_and(|s| !s.contains("~~")));
    assert!(summary.as_deref().is_some_and(|s| s.contains("foo_bar")));

    // Zero-hit pub helpers across crate
    assert_eq!(normalize_cap(None), None);
    assert_eq!(normalize_cap(Some(0)), None);
    assert_eq!(normalize_cap(Some(-3)), None);
    assert_eq!(normalize_cap(Some(42)), Some(42));

    assert_eq!(
        similar_message_text("NullPointerException in charge()"),
        "NullPointerException in charge()"
    );
    assert_eq!(similar_message_text(&"x".repeat(2000)).chars().count(), 500);

    let paths = vec![
        "services/billing/src/charge.ts".to_string(),
        "apps/web/src/index.ts".to_string(),
    ];
    let tree = IndexedFiles::of(&paths);
    let matched = tree.longest_tree_match("billing/src/charge.ts");
    assert!(matched.is_some());
    assert!(tree.longest_tree_match("nonexistent/file.rs").is_none());

    let stranded = StrandedReport {
        nothing_done: 2,
        interrupted: 1,
        failed: 3,
        first_error: None,
    };
    assert!(stranded.summary().contains("settled 3 stranded fix(es)"));

    for raw in [
        "TraceLatencyRegression",
        "TraceFailingOperation",
        "TraceSlowOperation",
        "unknown",
    ] {
        let _ = TraceInsightKind::parse(raw);
    }

    for kind in [
        ChangeImpactVerdict::Suspect,
        ChangeImpactVerdict::NoStep,
        ChangeImpactVerdict::Unknown,
    ] {
        assert!(!kind.as_str().is_empty());
    }

    for kind in [
        PerformanceFindingType::NPlusOneQuery,
        PerformanceFindingType::DominantSpan,
        PerformanceFindingType::SequentialSiblings,
    ] {
        assert!(!kind.as_str().is_empty());
    }
}

#[tokio::test]
async fn covers_public_p0_and_zero_hit_pg_helpers() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'PubCovProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("pc-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'User', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("u-{}@example.com", user_id.simple()))
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Outage', 'outage', $3, $4, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
               "feedInfoInMarkdown", "incidentFeedEventType", "displayColor"
           ) VALUES ($1, $2, $2, 1, $3, $4, '  ## Root Cause: DB pool exhausted  ', 'RootCause', '#ff0000')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "order", "color")
           VALUES ($1, 1, $2, 'Firing', 1, '#ff0000')"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
           VALUES ($1, 1, $2, 'High CPU', $3, $4, 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    // 1. P0 investigation_card::latest_posted_report (Incident with report + Alert without report)
    let inc_report = latest_posted_report(&pool, SubjectKind::Incident, inc_id).await?;
    assert_eq!(
        inc_report.as_deref(),
        Some("## Root Cause: DB pool exhausted")
    );
    let alert_report = latest_posted_report(&pool, SubjectKind::Alert, alert_id).await?;
    assert_eq!(alert_report, None);

    // 2. AskAiStore::cancel_raced_run & set_conversation_permission_mode
    let ask_store = AskAiStore::new(pool.clone());
    let conv_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "createdByUserId", "title", "permissionMode")
           VALUES ($1, 1, $2, $3, 'Test Conv', 'ReadOnly')"#,
    )
    .bind(conv_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "conversationId")
           VALUES ($1, 1, $2, 'Chat', 'Running', $3)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(conv_id)
    .execute(&pool)
    .await?;
    ask_store
        .set_conversation_permission_mode(conv_id, "Act")
        .await?;
    ask_store.cancel_raced_run(run_id, "raced").await?;

    // 3. FixProductionVerifier::with_round_two + chat_import::shared Debug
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
    let code = Arc::new(CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::new("jwt-pub")),
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    ));
    #[derive(Debug)]
    struct DummyLlm;
    #[async_trait::async_trait]
    impl crate::service::ProjectLlm for DummyLlm {
        async fn assert_project_ai_enabled(
            &self,
            _project_id: Uuid,
        ) -> Result<(), ou_db_pg::DbError> {
            Ok(())
        }
        async fn execute_with_logging(
            &self,
            _request: crate::service::AiLogRequest,
        ) -> Result<crate::service::AiLogResponse, ou_db_pg::DbError> {
            Err(ou_db_pg::DbError::BadData("dummy".to_string()))
        }
    }
    let _verifier = FixProductionVerifier::new(pool.clone(), Arc::clone(&db), ch)
        .with_round_two(code, Arc::new(DummyLlm));

    Ok(())
}

#[tokio::test]
async fn ai_ask_store_clips_overlong_error_messages_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let conv_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let msg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'ClipAskProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("cap-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Clip User', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("clip-{}@acme.test", user_id.simple()))
    .bind(format!("cu-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "createdByUserId", "title", "permissionMode")
           VALUES ($1, 1, $2, $3, 'Clip Conv', 'ReadOnly')"#,
    )
    .bind(conv_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "conversationId")
           VALUES ($1, 1, $2, 'Chat', 'Running', $3)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(conv_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "conversationId",
               "userId", "role", "status", "contentInMarkdown", "aiRunId"
           ) VALUES ($1, now(), now(), 1, $2, $3, $4, 'Assistant', 'InProgress', '', $5)"#,
    )
    .bind(msg_id)
    .bind(project_id)
    .bind(conv_id)
    .bind(user_id)
    .bind(run_id)
    .execute(&pool)
    .await?;

    let ask_store = AskAiStore::new(pool.clone());
    let long_run_err = "r".repeat(700);
    let long_msg_err = "m".repeat(700);
    ask_store.cancel_raced_run(run_id, &long_run_err).await?;
    ask_store.fail_message(msg_id, &long_msg_err).await?;

    let (run_status, run_err): (String, Option<String>) =
        sqlx::query_as(r#"SELECT "status", "errorMessage" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(run_status, "Cancelled");
    assert_eq!(run_err.as_deref(), Some("r".repeat(500).as_str()));

    let (msg_status, msg_err): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "errorMessage" FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(msg_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(msg_status, "Error");
    assert_eq!(msg_err.as_deref(), Some("m".repeat(500).as_str()));
    Ok(())
}
