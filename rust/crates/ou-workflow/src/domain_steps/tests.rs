use super::*;
use crate::components::BaseModelStore;
use crate::principal::RunPrincipal;
use crate::test_step_context::StepHarness;
use parking_lot::Mutex;
use std::sync::Arc;

#[derive(Debug)]
struct MockAi {
    seen_principal_project: Mutex<Option<String>>,
}

impl MockAi {
    fn new() -> Self {
        Self {
            seen_principal_project: Mutex::new(None),
        }
    }
}

#[async_trait]
impl AiTextBackend for MockAi {
    async fn generate(
        &self,
        _request: AiGenerateTextRequest,
    ) -> Result<AiGenerateTextResult, WorkflowError> {
        Ok(AiGenerateTextResult {
            content: "```json\n{\"action\":\"escalate\"}\n```".to_string(),
            structured_output: None,
            provider_name: "OpenAI".to_string(),
            model_name: "gpt-4o-mini".to_string(),
            total_tokens: 120,
            completion_tokens: 20,
            tool_calls: 0,
            steps_used: 1,
            llm_log_id: "log-1".to_string(),
        })
    }

    async fn generate_with_principal(
        &self,
        request: AiGenerateTextRequest,
        principal: Option<&RunPrincipal>,
    ) -> Result<AiGenerateTextResult, WorkflowError> {
        *self.seen_principal_project.lock() = principal.map(|p| p.project_id.clone());
        self.generate(request).await
    }
}

#[derive(Debug)]
struct PrincipalCapturingPageBackend {
    seen_principal_project: Mutex<Option<String>>,
    seen_workflow_id: Mutex<Option<String>>,
    paged_users: Vec<PagedPerson>,
}

#[async_trait]
impl OnCallPageBackend for PrincipalCapturingPageBackend {
    async fn page(&self, _request: OnCallPageRequest) -> Result<OnCallPageResult, WorkflowError> {
        Ok(OnCallPageResult {
            succeeded: true,
            summary: "Paged 2 user(s).".to_string(),
            paged_users: self.paged_users.clone(),
            started_policy_ids: Vec::new(),
            alert_id: Some("alert-123".to_string()),
            incident_id: None,
            error: None,
        })
    }

    async fn page_with_principal(
        &self,
        request: OnCallPageRequest,
        principal: Option<&RunPrincipal>,
    ) -> Result<OnCallPageResult, WorkflowError> {
        *self.seen_principal_project.lock() = principal.map(|p| p.project_id.clone());
        *self.seen_workflow_id.lock() = principal.map(|p| p.workflow_id.clone());
        self.page(request).await
    }
}

#[tokio::test]
async fn page_users_and_policy_steps_work_with_fallback_store() {
    let mut harness = StepHarness::new();
    let user_id = Uuid::new_v4().to_string();
    let policy_id = Uuid::new_v4().to_string();
    harness.models.seed_record(
        "OnCallDutyPolicy",
        "proj-1",
        &policy_id,
        json!({ "_id": policy_id, "projectId": "proj-1", "name": "Primary" })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        false,
    );

    let user_args = json!({
        "users": [user_id.clone()],
        "about": "new-alert",
        "title": "High latency"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let u_out = run_on_call_page_step("page-users", &user_args, None, &mut harness.context())
        .await
        .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
    assert_eq!(u_out.execute_port, "success");
    assert!(u_out.return_values["alert-id"].is_string());
    // A5-T6-03: paged-users emits {"id", "name", "email"} (with empty string when email is None).
    assert_eq!(
        u_out.return_values["paged-users"],
        json!([{ "id": user_id, "name": user_id, "email": "" }])
    );

    let policy_args = json!({
        "on-call-policies": [policy_id],
        "about": "new-alert",
        "title": "DB down"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let p_out = run_on_call_page_step(
        "page-on-call-policy",
        &policy_args,
        None,
        &mut harness.context(),
    )
    .await
    .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
    assert_eq!(p_out.execute_port, "success");
    assert!(p_out.return_values["summary"]
        .as_str()
        .is_some_and(|s| s.contains("Started 1 on-call policy")));
}

#[tokio::test]
async fn page_step_forwards_principal_and_emits_id_name_email_schema() {
    let mut harness = StepHarness::new();
    let user_a = Uuid::new_v4().to_string();
    let user_b = Uuid::new_v4().to_string();
    let backend = PrincipalCapturingPageBackend {
        seen_principal_project: Mutex::new(None),
        seen_workflow_id: Mutex::new(None),
        paged_users: vec![
            PagedPerson {
                user_id: user_a.clone(),
                name: "Alice".to_string(),
                email: Some("alice@example.com".to_string()),
            },
            PagedPerson {
                user_id: user_b.clone(),
                name: "Bob".to_string(),
                email: None,
            },
        ],
    };
    let args = json!({
        "users": [user_a.clone(), user_b.clone()],
        "about": "new-alert",
        "title": "CPU spike"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let out = run_on_call_page_step("page-users", &args, Some(&backend), &mut harness.context())
        .await
        .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
    assert_eq!(out.execute_port, "success");
    assert_eq!(
        backend.seen_principal_project.lock().as_deref(),
        Some("proj-1")
    );
    assert_eq!(backend.seen_workflow_id.lock().as_deref(), Some("wf-1"));
    assert_eq!(
        out.return_values["paged-users"],
        json!([
            { "id": user_a, "name": "Alice", "email": "alice@example.com" },
            { "id": user_b, "name": "Bob", "email": "" }
        ])
    );
    // Ensure old broken `userId` key is no longer emitted.
    assert!(out.return_values["paged-users"][0].get("userId").is_none());
}

#[tokio::test]
async fn page_fallback_validates_targets_before_creating_new_alert_and_excludes_private_records() {
    let mut harness = StepHarness::new();
    let missing_team_id = Uuid::new_v4().to_string();
    let missing_policy_id = Uuid::new_v4().to_string();
    let private_incident_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();

    harness.models.seed_record(
        "Incident",
        "proj-1",
        &private_incident_id,
        json!({ "_id": private_incident_id, "projectId": "proj-1", "title": "Secret Incident" })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        true,
    );

    // 1. Empty team with about=new-alert must fail WITHOUT creating any stray Alert row.
    let team_args = json!({
        "teams": [missing_team_id],
        "about": "new-alert",
        "title": "Must not leave stray alert"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let team_out = run_on_call_page_step("page-team", &team_args, None, &mut harness.context())
        .await
        .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
    assert_eq!(team_out.execute_port, "error");
    assert!(team_out.return_values.get("alert-id").is_none());

    // 2. Non-existent policy with about=new-alert must fail WITHOUT creating any stray Alert row.
    let pol_args = json!({
        "on-call-policies": [missing_policy_id],
        "about": "new-alert",
        "title": "Must not leave stray alert 2"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let pol_out = run_on_call_page_step(
        "page-on-call-policy",
        &pol_args,
        None,
        &mut harness.context(),
    )
    .await
    .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
    assert_eq!(pol_out.execute_port, "error");
    assert!(pol_out.return_values.get("alert-id").is_none());

    let alerts = harness
        .models
        .find_many("Alert", &harness.principal, &Map::new(), None, 100)
        .await
        .unwrap_or_default();
    assert!(
        alerts.is_empty(),
        "invalid page targets must not create orphan Alert rows, found: {alerts:?}"
    );

    // 3. Paging about a private Incident must fail and must never leak its title.
    let priv_args = json!({
        "users": [user_id],
        "about": "incident",
        "incident-id": private_incident_id
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let priv_out = run_on_call_page_step("page-users", &priv_args, None, &mut harness.context())
        .await
        .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
    assert_eq!(priv_out.execute_port, "error");
    let serialized = priv_out.return_values.to_string();
    assert!(
        !serialized.contains("Secret Incident"),
        "private incident title must never leak: {serialized}"
    );
}

#[tokio::test]
async fn page_observers_rejected_for_new_alert() {
    let mut harness = StepHarness::new();
    let user_id = Uuid::new_v4().to_string();
    let args = json!({
        "users": [user_id],
        "about": "new-alert",
        "title": "Test",
        "page-as": "Observers"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let res = run_on_call_page_step("page-users", &args, None, &mut harness.context()).await;
    assert!(res.is_err());
}

#[tokio::test]
async fn runbook_run_queues_execution_on_out_port() {
    let mut harness = StepHarness::new();
    let rb_id = Uuid::new_v4().to_string();
    let empty_rb_id = Uuid::new_v4().to_string();
    harness.models.seed_record(
        "Runbook",
        "proj-1",
        &rb_id,
        json!({
            "_id": rb_id,
            "projectId": "proj-1",
            "name": "Restart API",
            "isEnabled": true,
            "steps": [
                { "id": "s1", "type": "Manual", "title": "Confirm restart", "order": 1 }
            ]
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        false,
    );
    harness.models.seed_record(
        "Runbook",
        "proj-1",
        &empty_rb_id,
        json!({ "_id": empty_rb_id, "projectId": "proj-1", "isEnabled": true, "steps": [] })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        false,
    );
    let args = json!({
        "runbookId": rb_id,
        "inputs": "{ env: 'prod', }"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let out = run_runbook_step(&args, None, &mut harness.context())
        .await
        .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
    assert_eq!(out.execute_port, "out");
    assert_eq!(out.return_values["status"], json!("Scheduled"));

    let exec_id = out.return_values["runbookExecutionId"]
        .as_str()
        .unwrap_or_default();
    let models = Arc::clone(&harness.models);
    let exec_rows = models
        .find_many(
            "RunbookExecution",
            harness.context().principal,
            &json!({ "_id": exec_id })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            None,
            1,
        )
        .await
        .unwrap_or_default();
    let exec = exec_rows.first();
    assert!(exec
        .as_ref()
        .and_then(|r| r.get("stepExecutions"))
        .and_then(Value::as_array)
        .is_some_and(|steps| steps.len() == 1 && steps[0]["status"] == json!("Pending")));
    assert_eq!(
        exec.as_ref().and_then(|r| r.get("requeueCount")),
        Some(&json!(0))
    );

    let empty_args = json!({ "runbookId": empty_rb_id })
        .as_object()
        .cloned()
        .unwrap_or_default();
    let empty_out = run_runbook_step(&empty_args, None, &mut harness.context())
        .await
        .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
    assert_eq!(empty_out.execute_port, "error");
}

#[tokio::test]
async fn ai_generate_text_strips_base64_and_parses_structured_output() {
    let mut harness = StepHarness::new();
    let mock_ai = MockAi::new();
    let args = json!({
        "prompt": "Decide action for ![](data:image/png;base64,AAAAABBBBBCCCCC)",
        "output-schema": {
            "type": "object",
            "required": ["action"]
        }
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let out = run_ai_generate_text(&args, Some(&mock_ai), &mut harness.context())
        .await
        .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
    assert_eq!(out.execute_port, "success");
    assert_eq!(
        out.return_values["structured-output"],
        json!({ "action": "escalate" })
    );
    assert_eq!(out.return_values["provider"], json!("OpenAI"));
    assert_eq!(
        mock_ai.seen_principal_project.lock().as_deref(),
        Some("proj-1")
    );
}

/// Regression for A4-T8-13 [ou-workflow]: `run_page_with_model_store` (`OnCallPolicies`)
/// must NOT swallow `create_one("OnCallDutyPolicyExecutionLog")` errors or claim the policy
/// was started when creation fails.
#[tokio::test]
async fn page_on_call_policy_surfaces_create_one_error_without_pushing_started_id() {
    #[derive(Debug)]
    struct FailingCreatePolicyStore {
        policy_id: String,
        project_id: String,
    }

    #[async_trait]
    impl BaseModelStore for FailingCreatePolicyStore {
        async fn is_private_record(&self, _table_name: &str, _record_id: &str) -> bool {
            false
        }
        async fn create_one(
            &self,
            table_name: &str,
            _principal: &RunPrincipal,
            _data: Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            if table_name == "OnCallDutyPolicyExecutionLog" {
                return Err(WorkflowError::NotAuthorized(
                    "Missing CreateOnCallDutyPolicyExecutionLog permission".to_string(),
                ));
            }
            Ok(json!({ "_id": Uuid::new_v4().to_string() }))
        }
        async fn find_many(
            &self,
            table_name: &str,
            _principal: &RunPrincipal,
            _query: &Map<String, Value>,
            _select: Option<&Map<String, Value>>,
            _limit: usize,
        ) -> Result<Vec<Value>, WorkflowError> {
            if table_name == "OnCallDutyPolicy" {
                return Ok(vec![json!({
                    "_id": self.policy_id,
                    "projectId": self.project_id,
                    "name": "Primary On-Call"
                })]);
            }
            Ok(Vec::new())
        }
        async fn update_many(
            &self,
            _table_name: &str,
            _principal: &RunPrincipal,
            _query: &Map<String, Value>,
            _data: &Map<String, Value>,
            _limit: usize,
        ) -> Result<Vec<Value>, WorkflowError> {
            Ok(Vec::new())
        }
        async fn delete_many(
            &self,
            _table_name: &str,
            _principal: &RunPrincipal,
            _query: &Map<String, Value>,
            _limit: usize,
        ) -> Result<usize, WorkflowError> {
            Ok(0)
        }
    }

    let mut harness = StepHarness::new();
    let policy_id = Uuid::new_v4().to_string();
    let failing_store: Arc<dyn BaseModelStore> = Arc::new(FailingCreatePolicyStore {
        policy_id: policy_id.clone(),
        project_id: harness.principal.project_id.clone(),
    });
    let args = json!({
        "on-call-policies": [policy_id],
        "about": "new-alert",
        "title": "SEV-1",
        "message": "Wake primary"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let mut ctx = harness.context();
    ctx.model_store = failing_store;
    let out = run_on_call_page_step("page-on-call-policy", &args, None, &mut ctx)
        .await
        .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "error": e.to_string() })));
    assert_eq!(out.execute_port, "error");
    let err_text = out.return_values["error"].as_str().unwrap_or_default();
    assert!(
        err_text.contains("Missing CreateOnCallDutyPolicyExecutionLog permission"),
        "expected surfaced create_one error, got: {err_text}"
    );

    let direct_req = OnCallPageRequest {
        project_id: ctx.project_id.to_string(),
        workflow_id: "wf-1".to_string(),
        target_kind: PageTargetKind::OnCallPolicies,
        target_ids: vec![policy_id],
        target_emails: Vec::new(),
        unreadable_targets: Vec::new(),
        about: OnCallPageAbout::NewAlert {
            title: "SEV-1".to_string(),
            message: Some("Wake primary".to_string()),
            alert_severity: None,
        },
        page_as: OnCallPageAs::Responders,
    };
    let direct = run_page_with_model_store(direct_req, &mut ctx).await;
    assert!(matches!(
        direct,
        Ok(ref r) if !r.succeeded
            && r.started_policy_ids.is_empty()
            && r.error.as_deref().is_some_and(|e| e.contains("Missing CreateOnCallDutyPolicyExecutionLog permission"))
    ));
}
