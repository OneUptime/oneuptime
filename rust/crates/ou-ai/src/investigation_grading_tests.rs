use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::DbError;
use sqlx::Row;
use uuid::Uuid;

use super::*;
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::{LlmLogRecord, LlmLogStatus};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubGradingLlm {
    ai_enabled: bool,
    daily_limit: bool,
    response: Result<String, String>,
}

#[async_trait]
impl ProjectLlm for StubGradingLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.ai_enabled {
            Ok(())
        } else {
            Err(DbError::BadData("AI disabled".to_string()))
        }
    }

    async fn reached_project_daily_limit(&self, _project_id: Uuid) -> bool {
        self.daily_limit
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        match &self.response {
            Ok(content) => Ok(AiLogResponse {
                content: content.clone(),
                tool_calls: None,
                stop_reason: None,
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: LlmLogRecord {
                    project_id: request.project_id,
                    llm_provider_id: None,
                    llm_provider_name: Some("Test".to_string()),
                    llm_type: Some("OpenAI".to_string()),
                    model_name: Some("gpt-4o-mini".to_string()),
                    is_global_provider: false,
                    cost_in_usd_cents: 0,
                    cost_per_million_tokens_in_usd_cents: None,
                    was_billed: false,
                    status: LlmLogStatus::Success,
                    status_message: None,
                    feature: Some(request.feature),
                    request_prompt: None,
                    response_preview: None,
                    incident_id: request.incident_id,
                    alert_id: request.alert_id,
                    scheduled_maintenance_id: None,
                    user_id: None,
                    ai_run_id: request.ai_run_id,
                    request_started_at: None,
                    request_completed_at: None,
                    duration_ms: Some(10),
                    total_tokens: 11,
                    completion_tokens: 1,
                    cached_input_tokens: 0,
                    cache_creation_tokens: 0,
                },
            }),
            Err(err) => Err(DbError::Database(err.clone())),
        }
    }
}

#[test]
fn pure_grading_helpers_cover_person_links_handles_messages_and_subjects() {
    assert_eq!(AutoGrade::Match.as_str(), "Match");
    assert_eq!(AutoGrade::Partial.as_str(), "Partial");
    assert_eq!(AutoGrade::Mismatch.as_str(), "Mismatch");

    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let inc = GradedSubject::Incident(inc_id);
    let alert = GradedSubject::Alert(alert_id);
    assert_eq!(inc.id(), inc_id);
    assert_eq!(alert.id(), alert_id);
    assert_eq!(inc.kind(), SubjectKind::Incident);
    assert_eq!(alert.kind(), SubjectKind::Alert);
    assert!(inc.describe().contains(&inc_id.to_string()));
    assert!(alert.describe().contains(&alert_id.to_string()));

    let msgs = grading_messages("Pool exhausted", "Analysis body");
    assert_eq!(msgs.len(), 2);
    assert!(msgs[1].content.contains("Pool exhausted"));
    assert!(msgs[1].content.contains("Analysis body"));

    assert_eq!(peoples_root_cause(Some("  manual  "), None), "");
    assert_eq!(
        peoples_root_cause(Some("  manual  "), Some(Uuid::new_v4())),
        "manual"
    );

    // Person link / handle / who-opened-it edge cases
    assert!(is_who_opened_it_root_cause(
        "Incident created via Microsoft Teams"
    ));
    assert!(is_who_opened_it_root_cause(
        "Incident created via the OneUptime AI copilot."
    ));
    assert!(is_who_opened_it_root_cause(
        "Alert created by [Ada \\(Lovelace\\)](https://example.com/u/1)"
    ));
    assert!(is_who_opened_it_root_cause(
        "Incident created by @oncall-bot on Slack."
    ));
    assert!(!is_who_opened_it_root_cause(""));
    assert!(!is_who_opened_it_root_cause(&"a".repeat(1200)));
    assert!(!is_who_opened_it_root_cause("Incident created by no-link"));
    assert!(!is_who_opened_it_root_cause(
        "Incident created by [bad\\](https://example.com)"
    ));
    assert!(!is_who_opened_it_root_cause(
        "Incident created by [multi\nline](https://example.com)"
    ));
    assert!(!is_who_opened_it_root_cause(
        "Incident created by [name](https://bad url)"
    ));
    assert!(!is_who_opened_it_root_cause(
        "Incident created by [](https://example.com)"
    ));
    assert!(!is_who_opened_it_root_cause(
        "Incident created by [name]no-parens"
    ));
    assert!(!is_who_opened_it_root_cause(&format!(
        "Incident created by [{}](https://example.com)",
        "x".repeat(600)
    )));
    assert!(!is_who_opened_it_root_cause(
        "Incident created by @ on Slack."
    ));
}

#[tokio::test]
async fn grade_on_resolve_persists_incident_and_alert_grades_and_skips_ineligible_runs(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let inc_run_id = Uuid::new_v4();
    let alert_run_id = Uuid::new_v4();
    let spawn_inc_id = Uuid::new_v4();
    let spawn_run_id = Uuid::new_v4();
    let no_feed_inc_id = Uuid::new_v4();
    let no_feed_run_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'GradingProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("gp-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Grader', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("grader-{}@example.com", user_id.simple()))
    .bind(format!("grader-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Resolved', 'resolved', 1, '#00ff00')"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'SEV1', 'sev1', 1, '#ff0000')"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "order", "color", "isResolvedState")
           VALUES ($1, 1, $2, 'Resolved', 1, '#00ff00', TRUE)"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed incident + completed investigation run + RootCause feed report
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "declaredAt",
               "rootCause", "createdByUserId"
           ) VALUES ($1, 1, $2, 'DB Exhausted', $3, $4, $5, NOW(), 'Connection pool saturated', $6)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "triggeredByIncidentId", "completedAt"
           ) VALUES ($1, 1, $2, 'Investigation', 'Completed', $3, NOW())"#,
    )
    .bind(inc_run_id)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (
               "version", "projectId", "incidentId", "aiRunId",
               "incidentFeedEventType", "feedInfoInMarkdown", "displayColor"
           ) VALUES (1, $1, $2, $3, 'RootCause', 'Pool ran out of connections.', '#3b82f6')"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .bind(inc_run_id)
    .execute(&pool)
    .await?;

    // 1. AI disabled -> skipped
    let disabled_llm = StubGradingLlm {
        ai_enabled: false,
        daily_limit: false,
        response: Ok("MATCH".to_string()),
    };
    assert_eq!(
        grade_on_resolve(
            &pool,
            &disabled_llm,
            project_id,
            GradedSubject::Incident(incident_id),
            Some("Pool saturated"),
        )
        .await,
        None
    );

    // 2. Daily limit reached -> skipped
    let capped_llm = StubGradingLlm {
        ai_enabled: true,
        daily_limit: true,
        response: Ok("MATCH".to_string()),
    };
    assert_eq!(
        grade_on_resolve(
            &pool,
            &capped_llm,
            project_id,
            GradedSubject::Incident(incident_id),
            Some("Pool saturated"),
        )
        .await,
        None
    );

    // 3. No completed investigation -> skipped
    let ok_llm = StubGradingLlm {
        ai_enabled: true,
        daily_limit: false,
        response: Ok("MATCH".to_string()),
    };
    assert_eq!(
        grade_on_resolve(
            &pool,
            &ok_llm,
            project_id,
            GradedSubject::Incident(Uuid::new_v4()),
            Some("Pool saturated"),
        )
        .await,
        None
    );

    // 4. Unparseable LLM output -> None, run stays ungraded
    let bad_parse_llm = StubGradingLlm {
        ai_enabled: true,
        daily_limit: false,
        response: Ok("Cannot decide".to_string()),
    };
    assert_eq!(
        grade_on_resolve(
            &pool,
            &bad_parse_llm,
            project_id,
            GradedSubject::Incident(incident_id),
            Some("Pool saturated"),
        )
        .await,
        None
    );

    // 5. LLM error -> caught & logged by grade_on_resolve, returns None
    let err_llm = StubGradingLlm {
        ai_enabled: true,
        daily_limit: false,
        response: Err("upstream timeout".to_string()),
    };
    assert_eq!(
        grade_on_resolve(
            &pool,
            &err_llm,
            project_id,
            GradedSubject::Incident(incident_id),
            Some("Pool saturated"),
        )
        .await,
        None
    );

    // 6. Successful MATCH grade persisted on AIRun
    assert_eq!(
        grade_on_resolve(
            &pool,
            &ok_llm,
            project_id,
            GradedSubject::Incident(incident_id),
            Some("Connection pool saturated"),
        )
        .await,
        Some(AutoGrade::Match)
    );
    let stored: Option<String> = sqlx::query(r#"SELECT "autoGrade" FROM "AIRun" WHERE "_id" = $1"#)
        .bind(inc_run_id)
        .fetch_one(&pool)
        .await?
        .try_get("autoGrade")?;
    assert_eq!(stored.as_deref(), Some("Match"));

    // 7. Re-grading an already graded run returns None
    assert_eq!(
        grade_on_resolve(
            &pool,
            &ok_llm,
            project_id,
            GradedSubject::Incident(incident_id),
            Some("Connection pool saturated"),
        )
        .await,
        None
    );

    // 8. Alert with fallback to Alert.rootCause + createdByUserId -> PARTIAL
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title", "currentAlertStateId",
               "alertSeverityId", "rootCause", "createdByUserId", "isOwnerNotifiedOfAlertCreation"
           ) VALUES ($1, 1, $2, 'High Latency', $3, $4, 'Cache cold after deploy', $5, FALSE)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "triggeredByAlertId", "completedAt"
           ) VALUES ($1, 1, $2, 'Investigation', 'Completed', $3, NOW())"#,
    )
    .bind(alert_run_id)
    .bind(project_id)
    .bind(alert_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertFeed" (
               "version", "projectId", "alertId", "aiRunId",
               "alertFeedEventType", "feedInfoInMarkdown", "displayColor"
           ) VALUES (1, $1, $2, $3, 'RootCause', 'Redis miss ratio jumped.', '#3b82f6')"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .bind(alert_run_id)
    .execute(&pool)
    .await?;

    let partial_llm = StubGradingLlm {
        ai_enabled: true,
        daily_limit: false,
        response: Ok("PARTIAL".to_string()),
    };
    assert_eq!(
        grade_on_resolve(
            &pool,
            &partial_llm,
            project_id,
            GradedSubject::Alert(alert_id),
            None,
        )
        .await,
        Some(AutoGrade::Partial)
    );

    // 9. Incident with completed run but NO posted feed analysis -> skipped
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "declaredAt"
           ) VALUES ($1, 1, $2, 'No Feed', $3, $4, $5, NOW())"#,
    )
    .bind(no_feed_inc_id)
    .bind(project_id)
    .bind(format!("nf-{}", no_feed_inc_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "triggeredByIncidentId", "completedAt"
           ) VALUES ($1, 1, $2, 'Investigation', 'Completed', $3, NOW())"#,
    )
    .bind(no_feed_run_id)
    .bind(project_id)
    .bind(no_feed_inc_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        grade_on_resolve(
            &pool,
            &ok_llm,
            project_id,
            GradedSubject::Incident(no_feed_inc_id),
            Some("Human root cause"),
        )
        .await,
        None
    );

    // 10. start_grading_on_resolve spawns background grading and writes Mismatch
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "declaredAt"
           ) VALUES ($1, 1, $2, 'Spawned', $3, $4, $5, NOW())"#,
    )
    .bind(spawn_inc_id)
    .bind(project_id)
    .bind(format!("sp-{}", spawn_inc_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "triggeredByIncidentId", "completedAt"
           ) VALUES ($1, 1, $2, 'Investigation', 'Completed', $3, NOW())"#,
    )
    .bind(spawn_run_id)
    .bind(project_id)
    .bind(spawn_inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (
               "version", "projectId", "incidentId", "aiRunId",
               "incidentFeedEventType", "feedInfoInMarkdown", "displayColor"
           ) VALUES (1, $1, $2, $3, 'RootCause', 'Blamed DNS.', '#3b82f6')"#,
    )
    .bind(project_id)
    .bind(spawn_inc_id)
    .bind(spawn_run_id)
    .execute(&pool)
    .await?;

    let mismatch_llm: Arc<dyn ProjectLlm> = Arc::new(StubGradingLlm {
        ai_enabled: true,
        daily_limit: false,
        response: Ok("MISMATCH".to_string()),
    });
    start_grading_on_resolve(
        pool.clone(),
        mismatch_llm,
        project_id,
        GradedSubject::Incident(spawn_inc_id),
        Some("Disk filled up".to_string()),
    );
    let mut observed: Option<String> = None;
    for _ in 0..40 {
        observed = sqlx::query(r#"SELECT "autoGrade" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(spawn_run_id)
            .fetch_one(&pool)
            .await?
            .try_get("autoGrade")?;
        if observed.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(observed.as_deref(), Some("Mismatch"));

    Ok(())
}
