use super::*;
use crate::code_fix::run_outcome::CodeTaskOutcomeRead;
use crate::llm::{LLMProviderConfig, LlmType};
use crate::pipelines::{ConfidenceLevel, ConfidenceSignal, InvestigationTldr};
use crate::store::pipelines::CodeWorkerKind;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn in_memory_pipeline_store_covers_conversations_runs_approvals_and_investigations(
) -> TestResult {
    let provider = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: None,
        base_url: None,
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let store = InMemoryAiPipelinesStore::with_default_global_llm(&provider);
    store.add_global_llm(GlobalLlmEntry {
        id: "global-claude".to_string(),
        name: "Claude".to_string(),
        llm_type: LlmType::Anthropic,
        model_name: "claude-3-5-sonnet".to_string(),
        is_default: false,
    });
    assert_eq!(store.list_global_llms().await?.len(), 2);
    assert_eq!(store.list_chat_providers(Some("proj-1")).await?.len(), 2);

    // Conversations & messages: create, update (preserving title when set, setting when None),
    // rename, feedback, missing lookups.
    let conv_id = "conv-1".to_string();
    let created_conv = store
        .upsert_conversation(UpsertConversationInput {
            conversation_id: conv_id.clone(),
            project_id: "proj-1".to_string(),
            title: None,
            last_message_at: None,
            created_by_user_id: Some("user-1".to_string()),
            llm_provider_id: None,
            permission_mode: None,
            page_context: None,
            incident_id: Some("inc-1".to_string()),
            alert_id: None,
        })
        .await?;
    assert!(created_conv.title.is_none());

    let updated_conv = store
        .upsert_conversation(UpsertConversationInput {
            conversation_id: conv_id.clone(),
            project_id: "proj-1".to_string(),
            title: Some("Initial Title".to_string()),
            last_message_at: Some(Utc::now()),
            created_by_user_id: None,
            llm_provider_id: Some("llm-1".to_string()),
            permission_mode: Some("AskForApproval".to_string()),
            page_context: Some(json!({"page": "incident"})),
            incident_id: None,
            alert_id: None,
        })
        .await?;
    assert_eq!(updated_conv.title.as_deref(), Some("Initial Title"));
    assert_eq!(updated_conv.llm_provider_id.as_deref(), Some("llm-1"));

    let run = store
        .create_run(AiRunRecord::new("run-1", "proj-1", "Chat", "Running"))
        .await?;
    assert_eq!(run.id, "run-1");
    assert!(store.get_run("missing").await?.is_none());
    assert!(store
        .update_run("missing", AiRunUpdate::default())
        .await?
        .is_none());

    let now = Utc::now();
    let patched = store
        .update_run(
            "run-1",
            AiRunUpdate {
                status: Some("WaitingForApproval".to_string()),
                started_at: Some(now),
                completed_at: Some(now),
                last_heartbeat_at: Some(now),
                llm_call_count: Some(2),
                tool_call_count: Some(3),
                total_tokens: Some(450),
                total_cost_in_usd_cents: Some(12),
                error_message: Some("transient".to_string()),
                paused_state: Some(json!({"step": 1})),
                analysis_tldr: Some("short summary".to_string()),
                task_outcome: Some(json!({"ok": true})),
                auto_grade: Some("Match".to_string()),
                auto_grade_at: Some(now),
                needs_user_input: Some(true),
                ai_agent_id: Some("agent-1".to_string()),
                attempt_count: Some(2),
            },
        )
        .await?
        .ok_or("expected patched run")?;
    assert_eq!(patched.llm_call_count, 2);
    assert_eq!(patched.tool_call_count, 3);
    assert!(patched.needs_user_input);

    let msg_user = store
        .create_conversation_message(CreateConversationMessageInput {
            id: Some("msg-1".to_string()),
            project_id: "proj-1".to_string(),
            conversation_id: conv_id.clone(),
            user_id: Some("user-1".to_string()),
            role: "User".to_string(),
            content_in_markdown: Some("Why is checkout failing?".to_string()),
            status: String::new(),
            ai_run_id: Some("run-1".to_string()),
            citations: None,
            error_message: Some("warn".to_string()),
            widgets: None,
            tool_actions: Some(json!([{"approvalId": "appr-1", "status": "pending"}])),
            user_feedback: Some("up".to_string()),
        })
        .await?;
    assert_eq!(msg_user.status, "Completed");

    let msg_asst = store
        .create_conversation_message(CreateConversationMessageInput {
            id: Some("msg-2".to_string()),
            project_id: "proj-1".to_string(),
            conversation_id: conv_id.clone(),
            user_id: None,
            role: "assistant".to_string(),
            content_in_markdown: Some("DB pool exhausted".to_string()),
            status: "Pending".to_string(),
            ai_run_id: Some("run-1".to_string()),
            citations: None,
            error_message: None,
            widgets: None,
            tool_actions: None,
            user_feedback: None,
        })
        .await?;
    assert_eq!(msg_asst.status, "Pending");

    assert!(store.get_conversation("missing").await?.is_none());
    let loaded = store
        .get_conversation(&conv_id)
        .await?
        .ok_or("expected conversation")?;
    assert_eq!(loaded.messages.len(), 2);
    assert_eq!(loaded.last_answer.as_deref(), Some("DB pool exhausted"));
    assert!(store.get_conversation_message("msg-1").await?.is_some());

    assert!(!store.rename_conversation("missing", "X").await?);
    assert!(store.rename_conversation(&conv_id, "Renamed").await?);
    assert!(!store.record_message_feedback("missing", "down").await?);
    assert!(store.record_message_feedback("msg-2", "up").await?);

    // Run events: auto-sequence + sorting
    let e1 = store
        .append_run_event(AppendRunEventInput {
            project_id: "proj-1".to_string(),
            ai_run_id: "run-1".to_string(),
            event_type: "RunStarted".to_string(),
            ..AppendRunEventInput::default()
        })
        .await?;
    assert_eq!(e1.sequence, 0);
    let e2 = store
        .append_run_event(AppendRunEventInput {
            project_id: "proj-1".to_string(),
            ai_run_id: "run-1".to_string(),
            event_type: "ToolCallCompleted".to_string(),
            tool_name: Some("query_logs".to_string()),
            ..AppendRunEventInput::default()
        })
        .await?;
    assert_eq!(e2.sequence, 1);
    assert_eq!(store.list_run_events("run-1").await?.len(), 2);

    // Approvals: bad decision, cross-tenant forbidden on run & message, approve, reject, no run
    assert!(store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-bad".to_string(),
            decision: "maybe".to_string(),
            ..ApprovalDecisionInput::default()
        })
        .await
        .is_err());
    assert!(store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-x".to_string(),
            decision: "approve".to_string(),
            project_id: Some("proj-other".to_string()),
            ai_run_id: Some("run-1".to_string()),
            ..ApprovalDecisionInput::default()
        })
        .await
        .is_err());
    assert!(store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-y".to_string(),
            decision: "reject".to_string(),
            project_id: Some("proj-other".to_string()),
            message_id: Some("msg-1".to_string()),
            ..ApprovalDecisionInput::default()
        })
        .await
        .is_err());
    let approved = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-1".to_string(),
            decision: "approve".to_string(),
            project_id: None,
            ai_run_id: None,
            message_id: Some("msg-1".to_string()),
            tool_name: Some("restart_service".to_string()),
            user_id: Some("user-1".to_string()),
        })
        .await?;
    assert!(approved.message_updated);
    assert!(approved.event_id.is_some());
    assert_eq!(
        store.approval_decision("appr-1").as_deref(),
        Some("approve")
    );

    let rejected_by_run = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-2".to_string(),
            decision: "reject".to_string(),
            project_id: Some("proj-1".to_string()),
            ai_run_id: Some("run-1".to_string()),
            message_id: None,
            tool_name: None,
            user_id: None,
        })
        .await?;
    assert_eq!(rejected_by_run.event_type, "ActionDenied");
    assert!(rejected_by_run.message_updated);

    let standalone = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-3".to_string(),
            decision: "reject".to_string(),
            ..ApprovalDecisionInput::default()
        })
        .await?;
    assert!(standalone.event_id.is_none());

    // Cancel run (both existing + missing) updates run & pending messages
    assert!(!store.cancel_run("missing-run").await?);
    assert!(store.is_run_cancelled("missing-run").await?);
    assert!(store.cancel_run("run-1").await?);
    assert!(store.is_run_cancelled("run-1").await?);
    let cancelled_msg = store
        .get_conversation_message("msg-2")
        .await?
        .ok_or("expected msg-2")?;
    assert_eq!(cancelled_msg.status, "Cancelled");

    // Investigations: begin, duplicate prevention, complete, fail, create, subject lookup, evidence, verdict
    assert!(!store.has_active_investigation("incident", "inc-9").await?);
    assert!(!store.has_active_investigation("other", "x").await?);
    let inv_run = store
        .try_begin_investigation(BeginInvestigationInput {
            id: Some("inv-1".to_string()),
            project_id: "proj-1".to_string(),
            subject_kind: "incident".to_string(),
            subject_id: "inc-9".to_string(),
            title: Some("Investigate".to_string()),
        })
        .await?
        .ok_or("expected started investigation")?;
    assert_eq!(inv_run.id, "inv-1");
    assert!(store.has_active_investigation("incident", "inc-9").await?);
    assert!(store
        .try_begin_investigation(BeginInvestigationInput {
            id: None,
            project_id: "proj-1".to_string(),
            subject_kind: "incident".to_string(),
            subject_id: "inc-9".to_string(),
            title: None,
        })
        .await?
        .is_none());

    assert!(store
        .complete_investigation(
            "missing",
            CompleteInvestigationInput {
                analysis: String::new(),
                confidence: ConfidenceSignal {
                    level: ConfidenceLevel::High,
                    rationale: "ok".to_string(),
                    evidence_count: 1,
                },
                tldr: None,
                evidence: Vec::new(),
            },
        )
        .await?
        .is_none());
    let completed = store
        .complete_investigation(
            "inv-1",
            CompleteInvestigationInput {
                analysis: "Pool exhausted".to_string(),
                confidence: ConfidenceSignal {
                    level: ConfidenceLevel::High,
                    rationale: "logs match".to_string(),
                    evidence_count: 1,
                },
                tldr: Some(InvestigationTldr {
                    summary: "Pool exhausted".to_string(),
                    next_step: "Scale pool".to_string(),
                }),
                evidence: vec![json!({"kind": "log"})],
            },
        )
        .await?
        .ok_or("expected completed investigation")?;
    assert_eq!(completed.subject_kind, "incident");

    let alert_run = store
        .try_begin_investigation(BeginInvestigationInput {
            id: Some("inv-alert".to_string()),
            project_id: "proj-1".to_string(),
            subject_kind: "alert".to_string(),
            subject_id: "alert-7".to_string(),
            title: None,
        })
        .await?
        .ok_or("expected alert investigation")?;
    assert!(store.has_active_investigation("alert", "alert-7").await?);
    let _ = store
        .complete_investigation(
            &alert_run.id,
            CompleteInvestigationInput {
                analysis: "Spike".to_string(),
                confidence: ConfidenceSignal {
                    level: ConfidenceLevel::Medium,
                    rationale: "metric".to_string(),
                    evidence_count: 0,
                },
                tldr: None,
                evidence: Vec::new(),
            },
        )
        .await?;
    assert!(!store.fail_investigation("missing", "boom").await?);
    assert!(store.fail_investigation("inv-alert", "boom").await?);

    let direct_inv = InvestigationRecord {
        id: "inv-direct".to_string(),
        project_id: "proj-1".to_string(),
        subject_kind: "alert".to_string(),
        subject_id: "alert-8".to_string(),
        status: "Running".to_string(),
        analysis: "Initial".to_string(),
        confidence: ConfidenceSignal {
            level: ConfidenceLevel::Low,
            rationale: "thin".to_string(),
            evidence_count: 1,
        },
        tldr: None,
        evidence: vec![json!({"k": 1})],
        verdict: None,
        created_at: Utc::now(),
    };
    store.create_investigation(direct_inv).await?;
    assert!(store.get_investigation("inv-direct").await?.is_some());
    assert!(store
        .find_investigation_by_subject("alert", "alert-8")
        .await?
        .is_some());
    store
        .append_investigation_evidence("inv-direct", "proj-1", json!({"k": 2}))
        .await?;
    assert_eq!(
        store
            .list_investigation_evidence("inv-direct")
            .await?
            .map(|v| v.len()),
        Some(2)
    );
    assert!(
        !store
            .record_investigation_verdict("missing", "helpful", None)
            .await?
    );
    assert!(
        store
            .record_investigation_verdict("inv-direct", "helpful", Some("user-1"))
            .await?
    );
    assert!(store.cancel_run("inv-direct").await?);

    Ok(())
}

#[tokio::test]
async fn in_memory_pipeline_store_covers_remediation_code_fix_prs_agents_insights_and_security(
) -> TestResult {
    let store = InMemoryAiPipelinesStore::new();
    let now = Utc::now();

    // Remediation suggestions & decisions + handoff
    let sug = AutoRemediationSuggestionRecord::new("sug-1", "proj-1", "Suggested");
    store.create_remediation_suggestion(sug.clone()).await?;
    store.upsert_remediation_suggestion(sug).await?;
    assert!(store.get_remediation_suggestion("sug-1").await?.is_some());
    assert!(store
        .update_remediation_suggestion("missing", AutoRemediationSuggestionUpdate::default())
        .await?
        .is_none());
    let patched_sug = store
        .update_remediation_suggestion(
            "sug-1",
            AutoRemediationSuggestionUpdate {
                status: Some("Approved".to_string()),
                rationale_markdown: Some("safe".to_string()),
                command_plan: Some(json!({"steps": []})),
                mcp_tool_call_plan: Some(json!({"calls": []})),
                approved_by_user_id: Some("user-1".to_string()),
                approved_at: Some(now),
                dismissed_by_user_id: Some("user-2".to_string()),
                dismissed_at: Some(now),
                saved_as_runbook_id: Some("rb-1".to_string()),
            },
        )
        .await?
        .ok_or("expected suggestion")?;
    assert_eq!(patched_sug.saved_as_runbook_id.as_deref(), Some("rb-1"));

    let dec = AutoRemediationDecisionRecord {
        id: "dec-1".to_string(),
        project_id: "proj-1".to_string(),
        incident_id: Some("inc-1".to_string()),
        alert_id: Some("alert-1".to_string()),
        stage: "WaitingForInvestigation".to_string(),
        entries: None,
        created_at: now,
        updated_at: now,
    };
    store.create_remediation_decision(dec).await?;
    assert!(store.get_remediation_decision("dec-1").await?.is_some());
    assert!(store
        .find_latest_remediation_decision_for_subject("incident", "inc-1")
        .await?
        .is_some());
    assert!(store
        .find_latest_remediation_decision_for_subject("alert", "alert-1")
        .await?
        .is_some());
    assert!(store
        .find_latest_remediation_decision_for_subject("other", "x")
        .await?
        .is_none());
    assert!(store
        .update_remediation_decision("missing", "Evaluated", None)
        .await?
        .is_none());
    assert!(
        !store
            .try_settle_remediation_decision("missing", "proj-1", None)
            .await?
    );
    assert!(
        !store
            .try_settle_remediation_decision("dec-1", "other-proj", None)
            .await?
    );
    assert!(
        store
            .try_settle_remediation_decision("dec-1", "proj-1", Some(json!(["ok"])))
            .await?
    );
    // Already Evaluated -> second settle returns false
    assert!(
        !store
            .try_settle_remediation_decision("dec-1", "proj-1", None)
            .await?
    );
    assert!(store
        .update_remediation_decision("dec-1", "Evaluated", Some(json!(["updated"])))
        .await?
        .is_some());

    // Code fix tasks, claiming, heartbeat, tool reservation, repo linking, finish
    let task_exc = CodeFixTaskRecord {
        id: "cf-1".to_string(),
        project_id: "proj-1".to_string(),
        task_type: "FixException".to_string(),
        status: "Queued".to_string(),
        source_id: Some("exc-1".to_string()),
        pull_request_url: None,
    };
    store.create_code_fix_task(task_exc).await?;
    let task_inc = CodeFixTaskRecord {
        id: "cf-2".to_string(),
        project_id: "proj-1".to_string(),
        task_type: "FixFromIncident".to_string(),
        status: "Queued".to_string(),
        source_id: Some("inc-2".to_string()),
        pull_request_url: None,
    };
    store.create_code_fix_task(task_inc).await?;

    assert!(store.get_code_fix_task("cf-1").await?.is_some());
    assert_eq!(
        store
            .find_code_fix_task_by_source_id("exc-1")
            .await?
            .map(|t| t.id),
        Some("cf-1".to_string())
    );
    assert_eq!(
        store
            .get_pending_code_fix_task(Some("proj-1"))
            .await?
            .map(|t| t.id),
        Some("cf-1".to_string())
    );

    let claimer = CodeFixClaimer {
        kind: CodeWorkerKind::ProjectRunner,
        worker_id: Some("runner-1".to_string()),
        project_id: Some("proj-1".to_string()),
        claimable_task_types: vec!["FixException".to_string()],
        keeps_connection_repositories_off: false,
        pushes_with_run_tokens: true,
    };
    assert_eq!(store.count_claimable_code_fix_runs(&claimer).await?, 1);
    let claimed = store
        .claim_next_code_fix_run(&claimer)
        .await?
        .ok_or("expected claimed task")?;
    assert_eq!(claimed.id, "cf-1");
    assert!(store.claim_next_code_fix_run(&claimer).await?.is_none());

    assert!(store.touch_run_heartbeat("cf-1", now).await?);
    assert!(!store.touch_run_heartbeat("cf-2", now).await?);

    assert!(
        store
            .reserve_code_agent_tool_call("cf-1", Some("runner-1"), Some(1))
            .await?
    );
    // Max reached + wrong agent + non-running
    assert!(
        !store
            .reserve_code_agent_tool_call("cf-1", Some("runner-1"), Some(1))
            .await?
    );
    assert!(
        !store
            .reserve_code_agent_tool_call("cf-1", Some("wrong-runner"), None)
            .await?
    );
    assert!(
        !store
            .reserve_code_agent_tool_call("cf-2", None, None)
            .await?
    );
    assert!(
        !store
            .reserve_code_agent_tool_call("missing", None, None)
            .await?
    );

    assert!(store.link_run_to_repository("cf-1", "repo-1").await?);
    assert!(!store.link_run_to_repository("missing", "repo-1").await?);
    for (exception_id, code_repository_id, held) in [
        (Some("exc-1"), None, Some("cf-1")),
        (Some("exc-1"), Some("repo-1"), Some("cf-1")),
        (Some("other"), None, None),
        (None, Some("repo-2"), None),
    ] {
        let run = store
            .active_code_fix_run_of_agent("runner-1", "proj-1", exception_id, code_repository_id)
            .await?;
        assert_eq!(
            run.as_deref(),
            held,
            "{exception_id:?} {code_repository_id:?}"
        );
    }

    // Seed exceptions, repos, agents, runners, GitHub installation
    store.seed_exception(CodeFixExceptionDetails {
        id: "exc-1".to_string(),
        project_id: "proj-1".to_string(),
        message: "NPE".to_string(),
        ..CodeFixExceptionDetails::default()
    });
    assert!(store
        .get_telemetry_exception_details("exc-1")
        .await?
        .is_some());

    store.seed_code_repository(CodeFixRepositoryRecord {
        id: "repo-1".to_string(),
        project_id: "proj-1".to_string(),
        name: "api".to_string(),
        ..CodeFixRepositoryRecord::default()
    });
    assert_eq!(
        store.list_project_code_repositories("proj-1").await?.len(),
        1
    );
    assert!(store.get_code_repository("repo-1").await?.is_some());
    store.bind_project_github_installation("proj-1", "inst-99");
    assert_eq!(
        store.project_github_installation_id("proj-1").await?,
        Some("inst-99".to_string())
    );

    store.register_ai_agent(AiAgentRecord {
        id: "agent-1".to_string(),
        project_id: Some("proj-1".to_string()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: "secret".to_string(),
    });
    store.register_runner(AiAgentRecord {
        id: "runner-1".to_string(),
        project_id: Some("proj-1".to_string()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: "runner-secret".to_string(),
    });
    assert!(store.get_ai_agent("agent-1").await?.is_some());
    assert_eq!(
        store
            .get_runner_for_code_fix("runner-1")
            .await?
            .map(|r| r.source),
        Some(CodeFixAgentSource::Runner)
    );
    assert!(store.heartbeat_ai_agent("agent-1", now).await?);
    assert!(store.heartbeat_runner("runner-1", now).await?);
    assert_eq!(store.agent_last_alive("runner-1"), Some(now));

    // Pull requests: record, record_opened (dedup), find, update state, count open
    let mut pr1 = PullRequestRecord::new_open("pr-1", "proj-1", "Fix NPE");
    pr1.ai_run_id = Some("cf-1".to_string());
    pr1.code_repository_id = Some("repo-1".to_string());
    pr1.pull_request_number = Some(12);
    pr1.pull_request_url = Some("https://github.com/acme/api/pull/12".to_string());
    pr1.repo_organization_name = Some("acme".to_string());
    pr1.repo_name = Some("api".to_string());
    pr1.pull_request_state = String::new();
    let saved_pr = store.record_pull_request(pr1.clone()).await?;
    assert_eq!(saved_pr.pull_request_state, "open");

    let (_, inserted_dup) = store.record_opened_pull_request(pr1).await?;
    assert!(!inserted_dup);

    let mut pr2 = PullRequestRecord::new_open("pr-2", "proj-1", "Second PR");
    pr2.ai_run_id = Some("cf-2".to_string());
    pr2.code_repository_id = Some("repo-1".to_string());
    pr2.pull_request_number = Some(13);
    pr2.repo_organization_name = Some("acme".to_string());
    pr2.repo_name = Some("api".to_string());
    pr2.pull_request_state = String::new();
    let (_, inserted_new) = store.record_opened_pull_request(pr2).await?;
    assert!(inserted_new);
    assert_eq!(store.recorded_pull_requests().len(), 2);
    for (number, is_recorded) in [(None, true), (Some(12), true), (Some(13), false)] {
        let found = store.find_recorded_pull_request("cf-1", "repo-1", number);
        assert_eq!(found.await?.is_some(), is_recorded, "{number:?}");
    }
    assert_eq!(
        store
            .count_open_pull_requests_for_repo(Some("proj-1"), "acme", "api")
            .await?,
        2
    );
    assert!(!store.update_pull_request_state("missing", "merged").await?);
    assert!(store.update_pull_request_state("pr-1", "merged").await?);
    assert_eq!(
        store
            .count_open_pull_requests_for_repo(Some("proj-1"), "acme", "api")
            .await?,
        1
    );

    // Finish code fix run
    assert!(
        !store
            .finish_code_fix_run(
                "cf-2",
                &CodeFixRunEnd {
                    status: "Completed".to_string(),
                    ..CodeFixRunEnd::default()
                }
            )
            .await?
    );
    assert!(
        store
            .finish_code_fix_run(
                "cf-1",
                &CodeFixRunEnd {
                    status: "Completed".to_string(),
                    error_message: Some("note".to_string()),
                    task_context: Some(json!({"done": true})),
                    outcome: Some(CodeTaskOutcomeRead {
                        outcome: json!({"reply": "Fixed"}),
                        changes: None,
                        needs_input: true,
                    }),
                }
            )
            .await?
    );

    // Insights: create, get, actions (Dismiss, Confirm/reopen, Resolve, Reopen, RecordTriage), list_asking
    let insight = AiInsightRecord {
        id: "ins-1".to_string(),
        project_id: "proj-1".to_string(),
        insight_type: "Exception".to_string(),
        status: "ActionRequired".to_string(),
        severity: "High".to_string(),
        fingerprint: "fp-1".to_string(),
        title: "Spike".to_string(),
        detail_markdown: "Details".to_string(),
        service_name: Some("api".to_string()),
        evidence: None,
        first_seen_at: now,
        last_seen_at: now,
        occurrence_count: 5,
        triage_ai_run_id: None,
        fix_ai_run_id: Some("cf-1".to_string()),
        triage_summary_markdown: None,
        triage_completed_at: None,
        human_verdict: None,
        human_verdict_at: None,
        human_verdict_by_user_id: None,
        classification: None,
    };
    store.create_insight(insight).await?;
    assert!(store.get_insight("ins-1").await?.is_some());
    let dismissed = store
        .apply_insight_action(
            "ins-1",
            AiInsightAction::Verdict {
                verdict: "Dismissed".to_string(),
                user_id: Some("user-1".to_string()),
            },
        )
        .await?
        .ok_or("expected insight")?;
    assert_eq!(dismissed.status, "Dismissed");
    let confirmed = store
        .apply_insight_action(
            "ins-1",
            AiInsightAction::Verdict {
                verdict: "Confirmed".to_string(),
                user_id: Some("user-1".to_string()),
            },
        )
        .await?
        .ok_or("expected insight")?;
    assert_eq!(confirmed.status, "FixOpened");
    let resolved = store
        .apply_insight_action(
            "ins-new",
            AiInsightAction::Resolve {
                user_id: Some("user-1".to_string()),
            },
        )
        .await?
        .ok_or("expected resolved insight")?;
    assert_eq!(resolved.status, "Resolved");
    let reopened = store
        .apply_insight_action("ins-new", AiInsightAction::Reopen { as_noted: false })
        .await?
        .ok_or("expected reopened insight")?;
    assert_eq!(reopened.status, "ActionRequired");
    assert!(reopened.human_verdict.is_none() && reopened.human_verdict_at.is_some());
    store
        .apply_insight_action("ins-new", AiInsightAction::Resolve { user_id: None })
        .await?;
    let noted_again = store
        .apply_insight_action("ins-new", AiInsightAction::Reopen { as_noted: true })
        .await?
        .ok_or("expected noted insight")?;
    assert_eq!(noted_again.status, "Detected");
    assert_eq!(noted_again.human_verdict_at, None);
    let brought_forward = store
        .apply_insight_action("ins-new", AiInsightAction::Reopen { as_noted: false })
        .await?
        .ok_or("expected insight")?;
    assert_eq!(brought_forward.status, "ActionRequired");
    let triaged = store
        .apply_insight_action(
            "ins-1",
            AiInsightAction::RecordTriage {
                triage_ai_run_id: Some("triage-1".to_string()),
                summary_markdown: "Triage done".to_string(),
            },
        )
        .await?
        .ok_or("expected triaged insight")?;
    assert_eq!(triaged.triage_ai_run_id.as_deref(), Some("triage-1"));
    assert_eq!(
        store.list_asking_insights("proj-1", None, 10).await?.len(),
        1
    );

    // Security cases: triage, cross-project mismatch, evidence, take over, page now, actions
    let sc = store
        .record_security_case_triage("case-1", "proj-1", "Summary 1", Some("TruePositive"))
        .await?
        .ok_or("expected security case")?;
    assert_eq!(sc.triage_summary, "Summary 1");
    assert!(store
        .record_security_case_triage("case-1", "other-proj", "Bad", None)
        .await?
        .is_none());
    let sc_upd = store
        .record_security_case_triage("case-1", "proj-1", "Summary 2", None)
        .await?
        .ok_or("expected updated security case")?;
    assert_eq!(sc_upd.triage_summary, "Summary 2");
    assert!(store.get_security_case_ai("case-1").await?.is_some());

    store
        .add_security_case_evidence(SecurityCaseEvidenceRecord {
            id: "ev-1".to_string(),
            project_id: "proj-1".to_string(),
            security_case_id: "case-1".to_string(),
            kind: "Log".to_string(),
            name: "Suspicious IP".to_string(),
            description: None,
            url: None,
            event_uid: None,
            event_time: None,
            event_snapshot: None,
            created_at: now,
        })
        .await?;
    assert_eq!(store.list_security_case_evidence("case-1").await?.len(), 1);
    assert!(!store.take_over_security_case("missing", None).await?);
    assert!(store.take_over_security_case("case-1", Some("u-1")).await?);
    assert!(!store.page_now_security_case("missing", None).await?);
    assert!(store.page_now_security_case("case-1", Some("u-1")).await?);

    store
        .create_security_case_ai_action(SecurityCaseAiActionRecord {
            id: "act-1".to_string(),
            project_id: "proj-1".to_string(),
            security_case_id: "case-1".to_string(),
            ai_run_id: None,
            kind: "BlockAddress".to_string(),
            area: Some("Edge".to_string()),
            mode: Some("Ask".to_string()),
            status: "Asked".to_string(),
            reason: "SettingAsks".to_string(),
            step_key: None,
            target: Some("1.2.3.4".to_string()),
            evidence: None,
            report: None,
            asked_at: Some(now),
            decided_at: None,
            decided_by_user_id: None,
            done_at: None,
        })
        .await?;
    assert!(store
        .decide_security_case_ai_action("case-1", "missing", "approve", None)
        .await?
        .is_none());
    assert!(store
        .decide_security_case_ai_action("wrong-case", "act-1", "approve", None)
        .await?
        .is_none());
    let approved_act = store
        .decide_security_case_ai_action("case-1", "act-1", "approve", Some("u-1"))
        .await?
        .ok_or("expected approved action")?;
    assert_eq!(approved_act.status, "Done");
    assert!(approved_act.done_at.is_some());
    let declined_act = store
        .decide_security_case_ai_action("case-1", "act-1", "reject", Some("u-1"))
        .await?
        .ok_or("expected declined action")?;
    assert_eq!(declined_act.status, "Declined");

    Ok(())
}
