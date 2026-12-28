use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_notifications::chat_ai::{
    format_slack_answer, format_teams_answer, ChatAiAnswerer, ChatAiOutcome, ChatAiRequest,
    ChatAiRole, ChatAiSurface, ChatAiTurn,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
use crate::governance::{AIAgentRunLimits, AIRunLane, AIRunStopReason};
use crate::llm::LLMToolCall;
use crate::run_limits::{run_limits_settings_url, AiRunLimitsSource};
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::{LlmLogRecord, LlmLogStatus};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockChatLlm {
    ai_enabled: bool,
    missing_provider_msg: Option<String>,
    daily_limit_msg: Option<String>,
    credits_msg: Option<String>,
    mode: &'static str,
    calls: AtomicUsize,
}

impl MockChatLlm {
    fn ok_with_tool() -> Self {
        Self {
            ai_enabled: true,
            missing_provider_msg: None,
            daily_limit_msg: None,
            credits_msg: None,
            mode: "tool_then_answer",
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl ProjectLlm for MockChatLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.ai_enabled {
            Ok(())
        } else {
            Err(DbError::BadData(AI_DISABLED_MESSAGE.to_string()))
        }
    }

    async fn missing_provider_refusal_message(&self, _project_id: Uuid) -> Option<String> {
        self.missing_provider_msg.clone()
    }

    async fn reached_project_daily_limit_message(&self, _project_id: Uuid) -> Option<String> {
        self.daily_limit_msg.clone()
    }

    async fn credits_refusal_message(&self, _project_id: Uuid) -> Option<String> {
        self.credits_msg.clone()
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.model_name = Some("gpt-4o".to_string());
        log.total_tokens = 120;
        log.completion_tokens = 20;
        match self.mode {
            "refuse_mid_run" => Err(DbError::BadData(
                PROJECT_AI_CREDITS_USED_UP_MESSAGE.to_string(),
            )),
            "fail_mid_run" => Err(DbError::Database("upstream 502".to_string())),
            "tool_then_answer" if n == 0 => Ok(AiLogResponse {
                content: String::new(),
                tool_calls: Some(vec![LLMToolCall {
                    id: "tc_1".to_string(),
                    name: "query_incidents".to_string(),
                    arguments: Map::from_iter([("limit".to_string(), json!(5))]),
                    arguments_parse_error: None,
                }]),
                stop_reason: None,
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            }),
            _ => Ok(AiLogResponse {
                content: "Checkout has 1 open incident [C1] and fake [C99].".to_string(),
                tool_calls: None,
                stop_reason: None,
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            }),
        }
    }
}

#[derive(Debug)]
struct MockObsTools;

#[async_trait]
impl ObservabilityToolExecutor for MockObsTools {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        _tool_name: &str,
        _arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        Ok(ToolExecutionOutcome {
            success: true,
            text: "INC-1 Checkout down".to_string(),
            row_count: Some(1),
            error_message: None,
            details: None,
        })
    }
}

#[derive(Debug)]
struct HighLimitSource;

#[async_trait]
impl AiRunLimitsSource for HighLimitSource {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        AIAgentRunLimits {
            max_wall_clock_ms: 60 * 60 * 1000,
            ..AIAgentRunLimits::default()
        }
    }

    fn settings_url(
        &self,
        _project_id: &str,
        _reason: AIRunStopReason,
        _limits: &AIAgentRunLimits,
    ) -> Option<String> {
        None
    }
}

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[tokio::test]
async fn live_chat_ai_answerer_covers_gates_channel_lookup_tools_refusals_and_surfaces(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'ChatOpsProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("chatops-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Seed Incident + Alert linked to workspace channel C-INC and C-ALT
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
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
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
               "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix",
               "postUpdatesToWorkspaceChannels"
           ) VALUES ($1, 1, $2, 'Checkout outage', 'checkout-outage', $3, $4, 42, 'INC-42', $5)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .bind(json!([{"id": "C-INC"}]))
    .execute(&pool)
    .await?;

    let alt_state = Uuid::new_v4();
    let alt_sev = Uuid::new_v4();
    let alt_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ($1, 1, $2, 'Open', '#ff0000', 1)"#,
    )
    .bind(alt_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(alt_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title", "currentAlertStateId",
               "alertSeverityId", "alertNumber", "postUpdatesToWorkspaceChannels"
           ) VALUES ($1, 1, $2, 'CPU high', $3, $4, 7, $5)"#,
    )
    .bind(alt_id)
    .bind(project_id)
    .bind(alt_state)
    .bind(alt_sev)
    .bind(json!([{"id": "C-ALT"}]))
    .execute(&pool)
    .await?;

    // 1. Pre-answer gate checks (AI disabled, daily limit, credits, allowed)
    let make_answerer = |llm: MockChatLlm| {
        LiveChatAiAnswerer::new(
            Arc::new(llm),
            Arc::new(MockObsTools),
            pool.clone(),
            Arc::clone(&service),
            false,
            Arc::new(HighLimitSource),
        )
        .with_external_mcp(None)
        .with_dashboard_url(Some("https://app.example.com/dashboard".to_string()))
    };

    let disabled = make_answerer(MockChatLlm {
        ai_enabled: false,
        ..MockChatLlm::ok_with_tool()
    });
    assert!(format!("{disabled:?}").contains("LiveChatAiAnswerer"));
    assert_eq!(
        disabled.check_before_answering(project_id).await.as_deref(),
        Some(AI_DISABLED_MESSAGE)
    );

    let daily = make_answerer(MockChatLlm {
        daily_limit_msg: Some("daily limit".to_string()),
        ..MockChatLlm::ok_with_tool()
    });
    assert_eq!(
        daily.check_before_answering(project_id).await.as_deref(),
        Some("daily limit")
    );

    let no_provider = make_answerer(MockChatLlm {
        missing_provider_msg: Some(crate::service::NO_LLM_PROVIDER_MESSAGE.to_string()),
        ..MockChatLlm::ok_with_tool()
    });
    assert_eq!(
        no_provider
            .check_before_answering(project_id)
            .await
            .as_deref(),
        Some(crate::service::NO_LLM_PROVIDER_MESSAGE)
    );
    assert_eq!(
        extract_chat_refusal_message(crate::service::NO_LLM_PROVIDER_MESSAGE).as_deref(),
        Some(crate::service::NO_LLM_PROVIDER_MESSAGE)
    );
    assert_eq!(
        extract_chat_refusal_message(crate::service::PINNED_LLM_PROVIDER_GONE_MESSAGE).as_deref(),
        Some(crate::service::PINNED_LLM_PROVIDER_GONE_MESSAGE)
    );

    let no_credits = make_answerer(MockChatLlm {
        credits_msg: Some(PROJECT_AI_CREDITS_USED_UP_MESSAGE.to_string()),
        ..MockChatLlm::ok_with_tool()
    });
    assert_eq!(
        no_credits
            .check_before_answering(project_id)
            .await
            .as_deref(),
        Some(PROJECT_AI_CREDITS_USED_UP_MESSAGE)
    );

    // 2. Slack answer with Incident channel context + history + tool call + citation stripping
    let ok_ans = make_answerer(MockChatLlm::ok_with_tool());
    assert_eq!(ok_ans.check_before_answering(project_id).await, None);
    let slack_out = ok_ans
        .answer_question(ChatAiRequest {
            project_id,
            user_id,
            props: owner_props(project_id, user_id),
            question: "What is broken?".to_string(),
            history: vec![
                ChatAiTurn {
                    role: ChatAiRole::User,
                    content: "   ".to_string(),
                },
                ChatAiTurn {
                    role: ChatAiRole::User,
                    content: "Hello".to_string(),
                },
                ChatAiTurn {
                    role: ChatAiRole::Assistant,
                    content: "Hi".to_string(),
                },
            ],
            surface: ChatAiSurface::Slack {
                command: Some("/ops".to_string()),
            },
            channel_id: Some("C-INC".to_string()),
        })
        .await;
    match slack_out {
        ChatAiOutcome::Answered(ans) => {
            assert_eq!(ans.citations.len(), 1);
            assert!(ans.content_in_markdown.contains("[C1]"));
            assert!(!ans.content_in_markdown.contains("[C99]"));
        }
        other => return Err(format!("expected Answered, got {other:?}").into()),
    }

    // 3. Microsoft Teams answer with Alert channel context
    let teams_ans = LiveChatAiAnswerer::new(
        Arc::new(MockChatLlm {
            mode: "direct",
            ..MockChatLlm::ok_with_tool()
        }),
        Arc::new(MockObsTools),
        pool.clone(),
        Arc::clone(&service),
        false,
        Arc::new(HighLimitSource),
    );
    let teams_out = teams_ans
        .answer_question(ChatAiRequest {
            project_id,
            user_id,
            props: owner_props(project_id, user_id),
            question: "Status?".to_string(),
            history: Vec::new(),
            surface: ChatAiSurface::MicrosoftTeams {
                bot_name: Some("OneUptime".to_string()),
            },
            channel_id: Some("C-ALT".to_string()),
        })
        .await;
    assert!(matches!(teams_out, ChatAiOutcome::Answered(_)));

    // 4. Mid-run policy refusal -> ChatAiOutcome::Refused
    let refused_ans = make_answerer(MockChatLlm {
        mode: "refuse_mid_run",
        ..MockChatLlm::ok_with_tool()
    });
    let refused = refused_ans
        .answer_question(ChatAiRequest {
            project_id,
            user_id,
            props: owner_props(project_id, user_id),
            question: "Status?".to_string(),
            history: Vec::new(),
            surface: ChatAiSurface::MicrosoftTeams { bot_name: None },
            channel_id: None,
        })
        .await;
    assert_eq!(
        refused,
        ChatAiOutcome::Refused(PROJECT_AI_CREDITS_USED_UP_MESSAGE.to_string())
    );

    // 5. Mid-run non-refusal error -> ChatAiOutcome::Failed
    let fail_ans = make_answerer(MockChatLlm {
        mode: "fail_mid_run",
        ..MockChatLlm::ok_with_tool()
    });
    let failed = fail_ans
        .answer_question(ChatAiRequest {
            project_id,
            user_id,
            props: owner_props(project_id, user_id),
            question: "Status?".to_string(),
            history: Vec::new(),
            surface: ChatAiSurface::Slack { command: None },
            channel_id: None,
        })
        .await;
    assert_eq!(failed, ChatAiOutcome::Failed);

    Ok(())
}

/// Whoever asks in Slack or Microsoft Teams is told why a read they may not use was not made,
/// and nothing is read or cited for it.
#[tokio::test]
async fn a_read_the_asker_may_not_use_is_answered_with_why_and_cites_nothing() -> TestResult {
    let project_id = Uuid::new_v4();
    let mut props = owner_props(project_id, Uuid::new_v4());
    if let Some(access) = props
        .user_tenant_access_permission
        .get_mut(&project_id.to_string())
    {
        access.permissions = vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("ReadTelemetryServiceLog"),
            UserPermission::block("ReadProjectMonitor").with_labels([Uuid::new_v4().to_string()]),
            UserPermission::block("ReadCodeRepository"),
        ];
    }
    let citations = Arc::new(Mutex::new(Vec::new()));
    let tools = ChatOpsTools {
        project_id,
        props,
        tools: Arc::new(MockObsTools),
        mcp: None,
        citations: Arc::clone(&citations),
    };
    let ask = async |tool: &str, arguments: Value| {
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        tools
            .execute_observability_tool(&project_id.to_string(), tool, &arguments)
            .await
    };
    let logs_of_a_host = json!({ "resourceType": "Host", "signal": "logs" });
    for (tool, arguments, why) in [
        (
            "query_data_stores",
            json!({}),
            "It needs one of these permissions: Project Owner, Project Admin, Security Admin, Security Member, Security Viewer, Read Data Store.",
        ),
        ("search_logs", json!({}), "blocks Read Logs, and"),
        (
            "query_resource_telemetry",
            logs_of_a_host,
            "blocks Read Logs, and",
        ),
        (
            "who_is_told",
            json!({}),
            "blocks Read Monitor on some labels, and",
        ),
        ("search_code", json!({}), "blocks Read Code Repository, and"),
    ] {
        let told = ask(tool, arguments).await?;
        assert!(!told.success && told.text.contains(why), "{tool}: {told:?}");
    }
    assert!(citations.lock().is_empty());
    // What they may use is read and cited.
    let metrics_of_a_host = json!({ "resourceType": "Host", "signal": "metrics" });
    let told = ask("query_resource_telemetry", metrics_of_a_host).await?;
    assert!(told.text.contains("INC-1 Checkout down"), "{told:?}");
    assert_eq!(citations.lock().len(), 1);
    Ok(())
}

/// Reads that take longer than [`ShortLimit`] gives an answer.
#[derive(Debug)]
struct SlowTools;

#[async_trait]
impl ObservabilityToolExecutor for SlowTools {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        tokio::time::sleep(Duration::from_millis(600)).await;
        MockObsTools
            .execute_observability_tool(project_id, tool_name, arguments)
            .await
    }
}

/// A project's time limit of half a second, with the link to its setting.
#[derive(Debug)]
struct ShortLimit;

#[async_trait]
impl AiRunLimitsSource for ShortLimit {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        AIAgentRunLimits {
            max_wall_clock_ms: 500,
            ..AIAgentRunLimits::default()
        }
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

/// Whoever asks in Slack or Microsoft Teams gets what was found by the time limit, and under it
/// which limit that was and where it is changed.
#[tokio::test]
async fn a_chat_apps_answer_past_its_time_is_posted_with_the_limits_note() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let user_id = Uuid::new_v4();
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Shop', 'shop') RETURNING "_id""#,
    )
    .fetch_one(&pool)
    .await?;
    for surface in [
        ChatAiSurface::Slack { command: None },
        ChatAiSurface::MicrosoftTeams { bot_name: None },
    ] {
        let is_slack = matches!(surface, ChatAiSurface::Slack { .. });
        let answerer = LiveChatAiAnswerer::new(
            Arc::new(MockChatLlm::ok_with_tool()),
            Arc::new(SlowTools),
            pool.clone(),
            Arc::clone(&service),
            false,
            Arc::new(ShortLimit),
        );
        let outcome = answerer
            .answer_question(ChatAiRequest {
                project_id,
                user_id,
                props: owner_props(project_id, user_id),
                question: "What is broken?".to_string(),
                history: Vec::new(),
                surface,
                channel_id: None,
            })
            .await;
        let ChatAiOutcome::Answered(answer) = outcome else {
            return Err(format!("expected Answered, got {outcome:?}").into());
        };
        let posted = if is_slack {
            format_slack_answer(&answer)
        } else {
            format_teams_answer(&answer, "OneUptime", None, false)
        };
        let link = format!(
            "](https://oneuptime.example.com/dashboard/{project_id}/settings/ai-features#LimitsPerRun)._"
        );
        let found_at = posted.find("Checkout has 1 open incident");
        let note_at = posted.find(&link);
        assert!(found_at.is_some() && found_at < note_at, "{posted}");
    }
    Ok(())
}
