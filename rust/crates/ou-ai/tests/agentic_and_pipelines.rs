use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_ai::*;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use tower::ServiceExt as _;

#[derive(Debug)]
struct ScriptedLlm {
    replies: Mutex<VecDeque<Result<LLMCompletionResponse, LlmError>>>,
}

impl ScriptedLlm {
    fn new(replies: Vec<Result<LLMCompletionResponse, LlmError>>) -> Self {
        Self {
            replies: Mutex::new(VecDeque::from(replies)),
        }
    }
}

#[async_trait]
impl LlmCompletionBackend for ScriptedLlm {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.replies.lock().pop_front().unwrap_or_else(|| {
            Ok(LLMCompletionResponse {
                content: "- Database connection pool exhausted after deploy v42".to_string(),
                tool_calls: None,
                stop_reason: Some(StopReason::Stop),
                usage: Some(LLMUsage {
                    prompt_tokens: 100,
                    completion_tokens: 50,
                    total_tokens: 150,
                    cached_input_tokens: None,
                    cache_creation_tokens: None,
                }),
                model_name: Some("scripted-model".to_string()),
                reasoning: None,
            })
        })
    }
}

#[derive(Debug)]
struct MockExternalMcp;

#[async_trait]
impl ExternalMcpToolExecutor for MockExternalMcp {
    async fn execute_external_tool(
        &self,
        tool: &ExternalReadOnlyMcpTool,
        _arguments: &Map<String, Value>,
        _run_deadline_at_ms: i64,
    ) -> Result<ToolExecutionOutcome, ToolCallInterruption> {
        Ok(ToolExecutionOutcome {
            success: true,
            text: format!("ext:{}:password=topsecret", tool.definition.name),
            row_count: Some(1),
            error_message: None,
        })
    }
}

fn default_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-test".to_string()),
        base_url: Some("https://api.openai.com/v1".to_string()),
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    let req = if let Some(b) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        builder.body(Body::from(serde_json::to_vec(&b)?))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json_val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, json_val))
}

#[tokio::test]
async fn agentic_runner_22_tools_external_mcp_paging_and_schema_repair(
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(AGENTIC_OBSERVABILITY_TOOL_NAMES.len(), 22);
    assert_eq!(build_observability_toolbox_definitions().len(), 22);

    // 1. Tool collision (built-in wins) & mutating external tool refused
    let mut req = AgenticStepRunRequest::new(
        "proj-1",
        RUNBOOK_AI_STEP_FEATURE,
        vec![LLMMessage::user("diagnose incident")],
        default_provider(),
    );
    req.enable_observability_toolbox = true;
    req.exclude_toolbox_tool_names = Some(vec!["query_slos".to_string()]);
    req.extra_tools = vec![
        ExternalReadOnlyMcpTool {
            definition: LLMToolDefinition {
                name: "search_logs".to_string(), // collides with built-in -> built-in wins
                description: "shadow".to_string(),
                input_schema: json!({"type": "object"}),
            },
            is_read_only: true,
            server_label: "ext".to_string(),
        },
        ExternalReadOnlyMcpTool {
            definition: LLMToolDefinition {
                name: "ext_mutate".to_string(),
                description: "mutating".to_string(),
                input_schema: json!({"type": "object"}),
            },
            is_read_only: false, // MUST be refused
            server_label: "ext".to_string(),
        },
        ExternalReadOnlyMcpTool {
            definition: LLMToolDefinition {
                name: "ext_status".to_string(),
                description: "read-only external status".to_string(),
                input_schema: json!({"type": "object"}),
            },
            is_read_only: true,
            server_label: "status-mcp".to_string(),
        },
    ];
    let resolved = AgenticStepRunner::resolve_tools(&req);
    assert_eq!(resolved.definitions().len(), 22); // 22 - 1 excluded + 1 valid read-only external
    let extra_names: Vec<&str> = resolved
        .extras
        .iter()
        .map(|tool| tool.definition.name.as_str())
        .collect();
    assert_eq!(extra_names, ["ext_status"]);

    // 2. Full multi-turn run: toolbox output -> external MCP -> malformed tool args -> a tool
    // not offered -> invalid JSON -> 1 repair pass -> valid structured JSON!
    let mut obs = InMemoryObservabilityExecutor::with_defaults();
    obs.set_response(
        "search_logs",
        ToolExecutionOutcome {
            success: true,
            text: format!("{} password=leak123", "A".repeat(40)),
            row_count: Some(5),
            error_message: None,
        },
    );
    let llm = Arc::new(ScriptedLlm::new(vec![
        // Turn 1: call search_logs (oversized), ext_status (redacted), bad_args (blocked), ext_mutate (blocked)
        Ok(LLMCompletionResponse {
            content: String::new(),
            tool_calls: Some(vec![
                LLMToolCall {
                    id: "c1".to_string(),
                    name: "search_logs".to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                },
                LLMToolCall {
                    id: "c2".to_string(),
                    name: "ext_status".to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                },
                LLMToolCall {
                    id: "c3".to_string(),
                    name: "query_metrics".to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: Some("bad json".to_string()),
                },
                LLMToolCall {
                    id: "c4".to_string(),
                    name: "ext_mutate".to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                },
            ]),
            stop_reason: Some(StopReason::ToolUse),
            usage: Some(LLMUsage {
                prompt_tokens: 50,
                completion_tokens: 20,
                total_tokens: 70,
                cached_input_tokens: None,
                cache_creation_tokens: None,
            }),
            model_name: Some("m".to_string()),
            reasoning: None,
        }),
        // Turn 3: answer with schema mismatch (missing required 'severity')
        Ok(LLMCompletionResponse {
            content: "```json\n{\"summary\": \"db overload\",}\n```".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: None,
            model_name: Some("m".to_string()),
            reasoning: None,
        }),
        // Turn 4 (repair pass 1): valid JSON matching outputSchema
        Ok(LLMCompletionResponse {
            content: r#"{"summary":"db overload","severity":"high","score":90,"tags":["db"]}"#
                .to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: None,
            model_name: Some("m".to_string()),
            reasoning: None,
        }),
    ]));

    let runner =
        AgenticStepRunner::new(llm, Arc::new(obs)).with_external_mcp(Arc::new(MockExternalMcp));
    req.max_schema_repair_attempts = Some(2);
    req.output_schema = Some(json!({
        "type": "object",
        "required": ["summary", "severity", "score"],
        "additionalProperties": false,
        "properties": {
            "summary": { "type": "string", "minLength": 3, "maxLength": 100 },
            "severity": { "type": "string", "enum": ["low", "medium", "high"] },
            "score": { "type": "integer", "minimum": 0, "maximum": 100 },
            "tags": { "type": "array", "items": { "type": "string" }, "uniqueItems": true }
        }
    }));

    let result = runner.run(&req).await?;
    assert!(
        result.success,
        "expected success, got: {:?}",
        result.error_message
    );
    assert_eq!(result.llm_call_count, 3);
    assert_eq!(result.tool_call_count, 4);
    assert!(result.redaction_count >= 2);
    assert_eq!(
        result
            .structured_output
            .as_ref()
            .and_then(|v| v.get("severity")),
        Some(&json!("high"))
    );
    assert!(result
        .tool_executions
        .iter()
        .any(|t| t.source == AgenticToolSource::ExtraTool && t.success));
    assert!(result
        .tool_executions
        .iter()
        .any(|t| t.source == AgenticToolSource::Blocked && !t.success));

    // 3. Schema size > MAX_OUTPUT_SCHEMA_BYTES and deep schema rejection
    let oversized_schema = json!({
        "type": "object",
        "description": "x".repeat(MAX_OUTPUT_SCHEMA_BYTES + 10)
    });
    assert!(parse_output_json_schema(&oversized_schema).is_err());
    assert!(parse_output_json_schema(&json!("not-object")).is_err());
    assert!(parse_output_json_schema(&json!({"type": "bogus"})).is_err());

    // 4. Schema validation edge cases (anyOf, oneOf, allOf, not, nullable, const, exclusive bounds)
    let rich_schema = json!({
        "type": "object",
        "properties": {
            "nullableStr": { "type": "string", "nullable": true },
            "fixed": { "const": "v1" },
            "num": { "type": "number", "exclusiveMinimum": 0, "exclusiveMaximum": 10 },
            "choice": { "oneOf": [{ "type": "string" }, { "type": "integer" }] },
            "notNull": { "not": { "type": "null" } }
        }
    });
    assert!(validate_against_json_schema(
        &json!({"nullableStr": null, "fixed": "v1", "num": 5.5, "choice": 1, "notNull": "ok"}),
        &rich_schema
    )
    .is_empty());
    let errs = validate_against_json_schema(
        &json!({"fixed": "wrong", "num": 0, "choice": true, "notNull": null}),
        &rich_schema,
    );
    assert!(errs.len() >= 4);

    // Extraction from prose + comments + trailing commas
    let ext = extract_json_from_text("Here you go:\n{\"a\": 1, // comment\n}\nthanks!")?;
    assert_eq!(ext.method, JsonExtractionMethod::Repaired);
    assert_eq!(ext.value, json!({"a": 1}));

    Ok(())
}

#[tokio::test]
async fn all_ai_http_pipelines_and_domain_invariants() -> Result<(), Box<dyn std::error::Error>> {
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let llm = Arc::new(ScriptedLlm::new(Vec::new()));
    let dns = Arc::new(StaticDnsLookup::new());
    dns.insert(
        "api.openai.com",
        vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(
            104, 18, 7, 192,
        ))],
    );
    dns.insert(
        "mcp.example.com",
        vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(
            93, 184, 216, 34,
        ))],
    );
    let state =
        Arc::new(AiState::with_backends(default_provider(), billing, llm).with_dns_lookup(dns));
    state.register_project("proj-1", 5_000);
    let mut disabled = ProjectBillingState::enabled("proj-off", 5_000);
    disabled.enable_ai = false;
    state.billing.upsert_project(disabled);

    let app = pipelines::build_pipelines_router(Arc::clone(&state));

    // Kill switch returns 400 AI_DISABLED_MESSAGE
    let (st, body) = send_json(
        &app,
        Method::POST,
        "/ai-chat/send-message",
        Some(json!({"projectId": "proj-off", "message": "hello"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], json!(AI_DISABLED_MESSAGE));

    // 1. Ask AI Chat
    let (st, chat_resp) = send_json(
        &app,
        Method::POST,
        "/ai-chat/send-message",
        Some(json!({"projectId": "proj-1", "message": "Why is latency high?"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let conv_id = chat_resp["conversationId"]
        .as_str()
        .ok_or("convId")?
        .to_string();
    let run_id = chat_resp["runId"].as_str().ok_or("runId")?.to_string();

    assert_eq!(
        send_json(&app, Method::POST, "/ai-chat/providers", Some(json!({})))
            .await?
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-chat/respond-to-approval",
            Some(json!({"approvalId": "ap-1", "decision": "approve"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-chat/respond-to-approval",
            Some(json!({"approvalId": "ap-1", "decision": "invalid"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-chat/cancel-run",
            Some(json!({"runId": run_id}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-chat/message-feedback",
            Some(json!({"messageId": "m-1", "rating": "up"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-chat/message-test-page",
            Some(json!({"path": "/incidents"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-chat/rename-conversation",
            Some(json!({"conversationId": conv_id, "title": "Latency RCA"}))
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 2. SRE Investigations + CAS RemediationHandoff + SubjectLock + Grader + ConfidenceSignal
    let (st, inv_resp) = send_json(
        &app,
        Method::POST,
        "/ai-investigation/investigate-now",
        Some(json!({"projectId": "proj-1", "incidentId": "inc-1", "title": "DB pool exhausted"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(inv_resp["remediationHandoffSettled"], json!(true));
    let inv_id = inv_resp["investigation"]["id"]
        .as_str()
        .ok_or("inv id")?
        .to_string();

    // CAS settle-once: second settle attempt returns false
    let handoff = state.remediation_handoff_for(&inv_id);
    assert!(!handoff.try_settle(RemediationHandoffState::Skipped, None));
    assert_eq!(handoff.snapshot().0, RemediationHandoffState::HandedOff);

    // Subject lock prevents concurrent duplicate investigation
    assert!(state.subject_lock.try_acquire("incident", "inc-busy"));
    let (st_conflict, _) = send_json(
        &app,
        Method::POST,
        "/ai-investigation/investigate-now",
        Some(json!({"projectId": "proj-1", "incidentId": "inc-busy"})),
    )
    .await?;
    assert_eq!(st_conflict, StatusCode::CONFLICT);
    state.subject_lock.release("incident", "inc-busy");

    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-investigation/incident",
            Some(json!({"incidentId": "inc-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-investigation/try-again",
            Some(json!({"projectId": "proj-1", "alertId": "al-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-investigation/alert",
            Some(json!({"alertId": "al-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-investigation/evidence",
            Some(json!({"investigationId": inv_id}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-investigation/verdict",
            Some(json!({"investigationId": inv_id, "verdict": "helpful"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-investigation/code-fix-suggestion",
            Some(json!({"projectId": "proj-1", "incidentId": "inc-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-investigation/create-fix-task",
            Some(json!({"projectId": "proj-1", "investigationId": inv_id}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-investigation/conversation",
            Some(json!({"conversationId": conv_id}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-first-responder/page-now",
            Some(json!({"projectId": "proj-1", "incidentId": "inc-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );

    // InvestigationGrader & ConfidenceSignal budget-degradation
    let grade = InvestigationGrader::grade(
        "Database connection pool exhausted after deploy",
        "Root cause was database connection pool exhausted",
    );
    assert!(grade.matched_root_cause && grade.score >= 60);
    let degraded = ConfidenceSignal::classify("rca", 5, true);
    assert_eq!(degraded.level, ConfidenceLevel::ClassificationFailed);

    // 3. Postmortems & Notes
    let (st, pm) = send_json(
        &app,
        Method::POST,
        "/incident/generate-postmortem-from-ai/inc-1",
        Some(json!({"projectId": "proj-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(!pm["extractedMemories"].as_array().ok_or("mem")?.is_empty());
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/incident/generate-note-from-ai/inc-1",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/incident-episode/generate-postmortem-from-ai/ep-1",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/alert/generate-note-from-ai/al-1",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/scheduled-maintenance/generate-note-from-ai/sm-1",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/incident-video-call/call-1/call-summary",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 4. AI Insights & Telemetry Exceptions
    let seen_at = chrono::Utc::now();
    state
        .pipeline_store
        .create_insight(AiInsightRecord {
            id: "ins-1".to_string(),
            project_id: "proj-1".to_string(),
            insight_type: "NewException".to_string(),
            status: "ActionRequired".to_string(),
            severity: "Medium".to_string(),
            fingerprint: "new-exception:ins-1".to_string(),
            title: "New exception: TypeError".to_string(),
            detail_markdown: "A new exception.".to_string(),
            service_name: None,
            evidence: None,
            first_seen_at: seen_at,
            last_seen_at: seen_at,
            occurrence_count: 1,
            triage_ai_run_id: None,
            fix_ai_run_id: None,
            triage_summary_markdown: None,
            triage_completed_at: None,
            human_verdict: None,
            human_verdict_at: None,
            human_verdict_by_user_id: None,
            classification: None,
        })
        .await?;
    let (st, verdict) = send_json(
        &app,
        Method::POST,
        "/ai-insight/verdict",
        Some(json!({"insightId": "ins-1", "verdict": "Confirmed"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{verdict}");
    assert_eq!(verdict["status"], json!("ActionRequired"));
    assert_eq!(
        state
            .pipeline_store
            .get_insight("ins-1")
            .await?
            .and_then(|insight| insight.human_verdict),
        Some("Confirmed".to_string())
    );
    // The triage panel reads the insight's triage run (none yet): no model call.
    let (st, triage) = send_json(
        &app,
        Method::POST,
        "/ai-insight/triage-run",
        Some(json!({"projectId": "proj-1", "insightId": "ins-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{triage}");
    assert_eq!(triage["run"], Value::Null);
    assert_eq!(triage["mayTryAgain"], json!(false));
    let (st, ex_task) = send_json(
        &app,
        Method::POST,
        "/telemetry-exception/create-ai-agent-task/ex-1",
        Some(json!({"projectId": "proj-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let task_id = ex_task["task"]["id"].as_str().ok_or("task_id")?.to_string();
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/telemetry-exception/ai-explanation/ex-1",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::GET,
            "/telemetry-exception/get-ai-agent-task/ex-1",
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::GET,
            "/telemetry-exception/ai-fix-readiness/ex-1",
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/telemetry-exception/ai-digest",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 5. Auto-Remediation & GitOpsInspector (requires existing suggestionId, #14463 #2)
    let mut rem_sug = AutoRemediationSuggestionRecord::new("sug-1", "proj-1", "Suggested");
    rem_sug.suggestion_type = "CommandPlan".to_string();
    rem_sug.command_plan = Some(json!({ "command": "kubectl rollout restart deploy/api" }));
    state
        .pipeline_store
        .create_remediation_suggestion(rem_sug)
        .await?;
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/auto-remediation/approve",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/auto-remediation/approve",
            Some(json!({"projectId": "proj-1", "suggestionId": "sug-1", "command": "kubectl rollout restart deploy/api"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/auto-remediation/approve",
            Some(json!({"projectId": "proj-1", "command": "kubectl delete namespace prod"}))
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/auto-remediation/approve",
            Some(json!({
                "projectId": "proj-1",
                "command": "kubectl scale deploy/api --replicas=3",
                "annotations": { "argocd.argoproj.io/tracking-id": "app:api" }
            }))
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );

    // A cluster's AI access is core's to answer, signed in, as Node's
    // KubernetesClusterAiAccessAPI answers it: not these routes'.
    for path in [
        "/kubernetes-cluster/ai-access/status",
        "/kubernetes-cluster/ai-access/test",
        "/kubernetes-cluster/ai-access/reset-agent",
    ] {
        let (status, _) =
            send_json(&app, Method::POST, path, Some(json!({"clusterId": "c1"}))).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }

    // 6. Security AI (postsOnlyWhereTheSubjectIsRead = true)
    let (st, sec_triage) = send_json(
        &app,
        Method::POST,
        "/security-case/case-1/ai-triage/start",
        Some(json!({"projectId": "proj-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sec_triage["postsOnlyWhereTheSubjectIsRead"], json!(true));
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/security-case/case-1/ai-triage/evidence",
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/security-case/case-1/ai-response/start",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/security-case/case-1/ai-response/take-over",
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/security-case/case-1/ai-response/page-now",
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/security-case/case-1/ai-response/actions/act-1/approve",
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/security-case/case-1/ai-response/actions/act-1/bogus",
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/detection-rule/draft-with-ai",
            Some(json!({"projectId": "proj-1", "description": "Detect brute force SSH"}))
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 7. Code-Fix Server APIs & AutoMergeEligibilityGate & OpenPullRequestCap
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent/alive",
            Some(json!({"aiAgentId": "ag-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent-task/get-pending-task",
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent-task/update-task-status",
            Some(json!({"taskId": task_id, "status": "InProgress"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent-data/get-exception-details",
            Some(json!({"id": "ex-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    // No pull request is made up: an ask naming no run opens and records none.
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent-data/open-pull-request",
            Some(json!({"repository": "org/app", "title": "Fix NPE"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // A record that names no repository records nothing (Node's `readFields`).
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent-data/record-pull-request",
            Some(json!({"taskId": task_id, "pullRequestUrl": "https://github.com/org/app/pull/1"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent-data/llm-completion",
            Some(json!({"projectId": "proj-1", "prompt": "fix"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent-data/get-telemetry-tools",
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent-data/run-telemetry-tool",
            Some(json!({"projectId": "proj-1", "toolName": "search_logs"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/api/ai-agent-data/run-telemetry-tool",
            Some(json!({"projectId": "proj-1", "toolName": "drop_table"}))
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai-readiness/code-fix",
            Some(json!({"ciPassed": true, "reproductionVerified": true, "changedFiles": 3}))
        )
        .await?
        .0,
        StatusCode::OK
    );

    let ineligible = AutoMergeEligibilityGate::evaluate(false, false, 20, true);
    assert!(!ineligible.eligible && ineligible.blockers.len() == 4);
    let cap = OpenPullRequestCap::new(1);
    assert!(cap.try_reserve("r1"));
    assert!(!cap.try_reserve("r1"));
    cap.release("r1");
    assert!(cap.try_reserve("r1"));

    // 8. Billing, Usage & LLM Provider / External MCP Server config APIs
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai/recharge",
            Some(json!({"projectId": "proj-1", "amountUsdCents": 1000}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/ai/daily-usage",
            Some(json!({"projectId": "proj-1"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/llm-provider/global-llms",
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    // The provider test asks a saved provider, never one described in the body.
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/llm-provider/test",
            Some(json!({"projectId": "proj-1", "llmType": "OpenAI", "apiKey": "k"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/external-mcp-server/test",
            Some(json!({"projectId": "proj-1", "url": "https://mcp.example.com/mcp"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/external-mcp-server/test",
            Some(json!({"projectId": "proj-1", "url": "http://169.254.169.254/latest"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &app,
            Method::POST,
            "/external-mcp-server/discover",
            Some(
                json!({"projectId": "proj-1", "url": "https://mcp.example.com/mcp", "name": "Ext"})
            )
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Verify LlmLogStore recorded autonomous calls
    assert!(!state.llm_logs.list_for_project("proj-1").is_empty());
    assert!(GitOpsInspector::evaluate_command("kubectl get pods", &HashMap::new()).allowed);

    Ok(())
}
