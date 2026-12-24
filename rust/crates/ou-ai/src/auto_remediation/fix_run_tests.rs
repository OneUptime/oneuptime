use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_code_host::allowance::EVERY_CODE_REPOSITORY;
use ou_db_pg::{DbError, ReadAudience};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;
use crate::ai_context::AiContextRule;
use crate::governance::{AIAgentRunLimits, AIRunLane, AIRunStopReason};
use crate::investigation::{Attempt, QueuedRunServices};
use crate::llm::{LLMToolDefinition, StopReason};
use crate::run_limits::{run_limits_settings_url, AiRunLimitsSource, PgAiRunLimitsReader};
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::{LlmLogRecord, LlmLogStatus};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct ScriptedLlm {
    mode: &'static str,
    drop_pool: Option<sqlx::PgPool>,
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.model_name = Some("gpt-4o-mini".to_string());
        log.total_tokens = 140;
        log.completion_tokens = 40;
        match self.mode {
            "ok" => Ok(AiLogResponse {
                content: "Root cause identified and fixed.".to_string(),
                tool_calls: None,
                stop_reason: Some(StopReason::Stop),
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            }),
            "limit" => {
                log.total_tokens = 50_000_000;
                Ok(AiLogResponse {
                    content: "Hit token budget while mitigating.".to_string(),
                    tool_calls: None,
                    stop_reason: Some(StopReason::Stop),
                    reasoning: None,
                    llm_log_id: Uuid::new_v4(),
                    llm_log: log,
                })
            }
            "drop_run" => {
                if let Some(pool) = &self.drop_pool {
                    let _ = sqlx::query(r#"DROP TABLE "AIRun" CASCADE"#)
                        .execute(pool)
                        .await;
                }
                Ok(AiLogResponse {
                    content: "Mitigation complete before DB failure.".to_string(),
                    tool_calls: None,
                    stop_reason: Some(StopReason::Stop),
                    reasoning: None,
                    llm_log_id: Uuid::new_v4(),
                    llm_log: log,
                })
            }
            "empty" => Ok(AiLogResponse {
                content: "   ".to_string(),
                tool_calls: None,
                stop_reason: Some(StopReason::Stop),
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            }),
            // Asks for one read after another, for as long as it is offered any; "late" takes
            // longer to ask than the run was given, "spent" spends all its tokens.
            "late" | "spent" if request.tools.is_some() => {
                if self.mode == "late" {
                    tokio::time::sleep(Duration::from_millis(600)).await;
                } else {
                    log.total_tokens = 5_000;
                }
                Ok(AiLogResponse {
                    content: String::new(),
                    tool_calls: Some(vec![LLMToolCall {
                        id: "read".to_string(),
                        name: "query_monitors".to_string(),
                        arguments: Map::new(),
                        arguments_parse_error: None,
                    }]),
                    stop_reason: Some(StopReason::ToolUse),
                    reasoning: None,
                    llm_log_id: Uuid::new_v4(),
                    llm_log: log,
                })
            }
            "late" => Ok(AiLogResponse {
                content: "Checkout was restarted and answers again.".to_string(),
                tool_calls: None,
                stop_reason: Some(StopReason::Stop),
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            }),
            _ => Err(DbError::BadData("simulated llm failure".to_string())),
        }
    }
}

/// The limits of a project, with the links to their settings.
#[derive(Debug)]
struct Limits(AIAgentRunLimits);

#[async_trait]
impl AiRunLimitsSource for Limits {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        self.0.clone()
    }

    fn settings_url(
        &self,
        project_id: &str,
        reason: AIRunStopReason,
        limits: &AIAgentRunLimits,
    ) -> Option<String> {
        let dashboard = Some("https://oneuptime.example.com/dashboard");
        run_limits_settings_url(dashboard, project_id, reason, limits)
    }
}

async fn seed_run(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    attempt: i32,
) -> Result<Uuid, sqlx::Error> {
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount", "title")
           VALUES ($1, 1, $2, 'RemediationExecution', 'Running', $3, 'Fix Run Test')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(attempt)
    .execute(pool)
    .await?;
    Ok(run_id)
}

fn make_services(pool: &sqlx::PgPool, mode: &'static str) -> QueuedRunServices {
    QueuedRunServices {
        pool: pool.clone(),
        clickhouse: None,
        project_llm: Arc::new(ScriptedLlm {
            mode,
            drop_pool: (mode == "drop_run").then(|| pool.clone()),
        }),
        run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
        external_mcp: None,
        model_service: None,
        remediation: None,
        recording_sample_percent: 0,
    }
}

/// Calls `run_fix` through ONE closure type so every completion/settle/error branch
/// accumulates in a single monomorphization of `run_fix` and `complete_and_settle_fix_run`.
async fn run_fix_case(
    services: &QueuedRunServices,
    run: FixRun,
    attempt: Attempt,
    fail_settle: bool,
) -> FixRunEnd {
    run_fix(services, run, attempt, move |analysis| async move {
        if fail_settle {
            Err("settle failed".to_string())
        } else {
            assert!(!analysis.is_empty());
            Ok(())
        }
    })
    .await
}

fn make_fix_run(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    run_id: Uuid,
    subject: Subject,
    brief: &str,
) -> FixRun {
    FixRun {
        run_id,
        project_id,
        subject,
        readers: RunReaders::known(pool, None, None, ReadAudience::of_project(project_id)),
        feature: "AutoRemediation",
        persona: "You are an SRE.".to_string(),
        question: "Fix the issue.".to_string(),
        brief: brief.to_string(),
        additional_instructions: vec!["Check deployment health.".to_string()],
        ai_context_rules: vec![AiContextRule {
            id: Uuid::new_v4(),
            name: "Ops rule".to_string(),
            ai_context: "Restart pods only when safe.".to_string(),
        }],
        run_tools: Vec::new(),
        reach: CommandReach::default(),
        run_shared: Arc::default(),
        mcp: None,
        mcp_call_tool: Some(LLMToolDefinition {
            name: CALL_MCP_TOOL.to_string(),
            description: "Call MCP tool".to_string(),
            input_schema: json!({"type": "object"}),
        }),
        preferred_provider: None,
        code_repositories: EVERY_CODE_REPOSITORY,
    }
}

#[tokio::test]
async fn run_fix_covers_completion_settle_ok_settle_err_empty_llm_error_and_superseded(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let gate = ChangesDecidedByTheToolkit;
    assert!(gate.is_action(CALL_MCP_TOOL));
    assert!(!gate.is_action("get_logs"));
    let mut dummy_call = LLMToolCall {
        id: "1".to_string(),
        name: CALL_MCP_TOOL.to_string(),
        arguments: Map::new(),
        arguments_parse_error: None,
    };
    assert!(matches!(
        gate.gate(&mut dummy_call, &[]).await,
        ActionVerdict::Run
    ));

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'FixRunProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("fr-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let incident_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();

    // 1. Happy path + embedded data omission + settle Ok (Incident subject)
    let r1 = seed_run(&pool, project_id, 1).await?;
    let a1 = Attempt::load(&pool, r1).await?;
    let embedded = format!("See image: data:image/png;base64,{}", "A".repeat(400));
    let end1 = run_fix_case(
        &make_services(&pool, "ok"),
        make_fix_run(
            &pool,
            project_id,
            r1,
            Subject::Incident(incident_id),
            &embedded,
        ),
        a1,
        false,
    )
    .await;
    assert!(matches!(
        end1,
        FixRunEnd::Completed {
            analysis: Some(_),
            ..
        }
    ));

    // 2. Settle fails (Alert subject) -> run still Completed, logs RunFailed activity
    let r2 = seed_run(&pool, project_id, 1).await?;
    let a2 = Attempt::load(&pool, r2).await?;
    let end2 = run_fix_case(
        &make_services(&pool, "ok"),
        make_fix_run(
            &pool,
            project_id,
            r2,
            Subject::Alert(alert_id),
            "Alert brief",
        ),
        a2,
        true,
    )
    .await;
    assert!(matches!(
        end2,
        FixRunEnd::Completed {
            analysis: Some(_),
            ..
        }
    ));

    // 3. Empty answer -> Completed with analysis: None
    let r3 = seed_run(&pool, project_id, 1).await?;
    let a3 = Attempt::load(&pool, r3).await?;
    let end3 = run_fix_case(
        &make_services(&pool, "empty"),
        make_fix_run(
            &pool,
            project_id,
            r3,
            Subject::Incident(incident_id),
            "Brief",
        ),
        a3,
        false,
    )
    .await;
    assert!(matches!(end3, FixRunEnd::Completed { analysis: None, .. }));

    // 4. LLM failure -> Ended
    let r4 = seed_run(&pool, project_id, 1).await?;
    let a4 = Attempt::load(&pool, r4).await?;
    let end4 = run_fix_case(
        &make_services(&pool, "err"),
        make_fix_run(
            &pool,
            project_id,
            r4,
            Subject::Incident(incident_id),
            "Brief",
        ),
        a4,
        false,
    )
    .await;
    assert!(matches!(end4, FixRunEnd::Ended(_)));

    // 5. Superseded attempt (DB moved to attempt 2 while attempt 1 runs) -> Ended(ATTEMPT_SUPERSEDED)
    let r5 = seed_run(&pool, project_id, 1).await?;
    let a5 = Attempt::load(&pool, r5).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "attemptCount" = 2 WHERE "_id" = $1"#)
        .bind(r5)
        .execute(&pool)
        .await?;
    let end5 = run_fix_case(
        &make_services(&pool, "ok"),
        make_fix_run(
            &pool,
            project_id,
            r5,
            Subject::Incident(incident_id),
            "Brief",
        ),
        a5,
        false,
    )
    .await;
    assert_eq!(end5, FixRunEnd::Ended(ATTEMPT_SUPERSEDED.to_string()));

    // 6. Token-budget limit reached -> emits ProgressLog stop_note_text warning and settles
    let r6 = seed_run(&pool, project_id, 1).await?;
    let a6 = Attempt::load(&pool, r6).await?;
    let end6 = run_fix_case(
        &make_services(&pool, "limit"),
        make_fix_run(
            &pool,
            project_id,
            r6,
            Subject::Incident(incident_id),
            "Brief",
        ),
        a6,
        false,
    )
    .await;
    assert!(matches!(end6, FixRunEnd::Completed { .. }));

    // 7. DB failure during completion UPDATE -> Ended("could not complete the run: ...")
    let r7 = seed_run(&pool, project_id, 1).await?;
    let a7 = Attempt::load(&pool, r7).await?;
    let end7 = run_fix_case(
        &make_services(&pool, "drop_run"),
        make_fix_run(
            &pool,
            project_id,
            r7,
            Subject::Incident(incident_id),
            "Brief",
        ),
        a7,
        false,
    )
    .await;
    assert!(matches!(end7, FixRunEnd::Ended(ref msg) if msg.contains("could not complete")));

    Ok(())
}

/// A round of a fix that a limit stops hands its fix what it found and did, with the note that
/// names the limit; where the limit left it no call to write with, the note alone.
#[tokio::test]
async fn a_fix_a_limit_stops_is_settled_with_what_it_found_and_the_note() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Shop', 'shop') RETURNING "_id""#,
    )
    .fetch_one(&pool)
    .await?;
    let half_a_second = AIAgentRunLimits {
        max_wall_clock_ms: 500,
        ..AIAgentRunLimits::default()
    };
    let few_tokens = AIAgentRunLimits {
        max_tokens: Some(1_000),
        ..AIAgentRunLimits::default()
    };
    for (mode, limits, found) in [
        (
            "late",
            half_a_second,
            Some("Checkout was restarted and answers again."),
        ),
        ("spent", few_tokens, None),
    ] {
        let services = QueuedRunServices {
            run_limits: Arc::new(Limits(limits)),
            ..make_services(&pool, mode)
        };
        let run_id = seed_run(&pool, project_id, 1).await?;
        let end = run_fix_case(
            &services,
            make_fix_run(
                &pool,
                project_id,
                run_id,
                Subject::Incident(Uuid::new_v4()),
                "Brief",
            ),
            Attempt::load(&pool, run_id).await?,
            false,
        )
        .await;
        let FixRunEnd::Completed {
            analysis: Some(analysis),
            ..
        } = end
        else {
            return Err(format!("{mode}: {end:?}").into());
        };
        let link = format!(
            "](https://oneuptime.example.com/dashboard/{project_id}/settings/ai-features#LimitsPerRun)._"
        );
        let note_at = analysis.find(&link).ok_or_else(|| analysis.clone())?;
        let found_at = found.map_or(Some(0), |found| analysis.find(found));
        assert!(found_at.is_some_and(|at| at < note_at), "{analysis}");
        let run: (String, i32) =
            sqlx::query_as(r#"SELECT status, "attemptCount" FROM "AIRun" WHERE "_id" = $1"#)
                .bind(run_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(run, ("Completed".to_string(), 1), "{mode}");
    }
    Ok(())
}
