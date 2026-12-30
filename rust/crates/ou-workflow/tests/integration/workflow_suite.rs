//! Comprehensive unit and integration tests for `ou-workflow`:
//! template engine, redaction, DAG engine, suspend/resume, sub-workflows,
//! Run-As authority, TimeoutJobs sweeper, and built-in + Schema-IR components.

use async_trait::async_trait;
use axum::{routing::get, Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::js_json::JsValue;
use ou_db_pg::UserPermission;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workflow::run_as::assert_may_start;
use ou_workflow::{
    cap_workflow_logs_text, evaluate_condition, extract_referenced_variables,
    get_secret_values_for_redaction, get_secret_workflow_variable_values, pascal_case_to_dashes,
    redact_secrets_from_json, redact_secrets_from_string, refresh_referenced_oauth_variables,
    running_workflow_stale_threshold_ms, serialize_value_for_json_string,
    static_builtin_descriptors, ApprovalDecision, ApprovalStatus, ComponentRegistry,
    EmptyValueOptions, ExecuteWorkflowRequest, InMemoryBaseModelStore, InMemoryWorkflowQueue,
    InMemoryWorkflowStore, NoopOAuth2Refresher, OAuth2TokenRefresher, OAuth2TokenUpdate,
    PgWorkflowQueue, RecordingIntegrationBackend, ResumeState, SensitiveValues, StorageMap,
    TemplateEngine, TimeoutJobsSweeper, VariableScopeRef, WorkflowDefinition, WorkflowEdge,
    WorkflowEngine, WorkflowError, WorkflowGraph, WorkflowLogRecord, WorkflowNode, WorkflowRunAs,
    WorkflowStatus, WorkflowStepTrace, WorkflowStore, WorkflowVariable, WorkflowVariableReference,
    WorkflowVariableType, DEFAULT_MAX_WORKFLOW_LOG_CHARS, FOREACH_HARD_MAX_ITEMS,
    MAX_EACH_BLOCKS_PER_EXPANSION, MAX_SLEEP_IN_MS, MAX_WORKFLOW_CALL_DEPTH,
    WORKFLOW_LOG_REDACTED_VALUE, WORKFLOW_MAX_RESUME_DATA_BYTES, WORKFLOW_QUEUE_NAME,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

/// The person a Request Approval step asks for.
const REQUESTER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

#[derive(Debug)]
struct StaticDns(Vec<IpAddr>);

#[async_trait]
impl DnsLookup for StaticDns {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(self.0.clone())
    }
}

#[derive(Debug)]
struct CountingOAuthRefresher {
    calls: AtomicUsize,
    next_token: String,
}

#[async_trait]
impl OAuth2TokenRefresher for CountingOAuthRefresher {
    async fn refresh_token(
        &self,
        _variable: &WorkflowVariable,
        _accept_token_refreshed_at_or_after: DateTime<Utc>,
        _timeout: Duration,
    ) -> Result<OAuth2TokenUpdate, WorkflowError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(OAuth2TokenUpdate {
            access_token: format!("{}-{n}", self.next_token),
            expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
            refreshed_at: Some(Utc::now()),
            did_refresh: true,
        })
    }
}

fn make_node(id: &str, component_id: &str, is_trigger: bool, args: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger,
        arguments: args.as_object().cloned().unwrap_or_default(),
        title: Some(id.to_string()),
    }
}

fn make_edge(from: &str, port: &str, to: &str) -> WorkflowEdge {
    WorkflowEdge {
        source_node_id: from.to_string(),
        source_port_id: port.to_string(),
        target_node_id: to.to_string(),
    }
}

fn make_workflow(
    id: &str,
    project_id: &str,
    nodes: Vec<WorkflowNode>,
    edges: Vec<WorkflowEdge>,
) -> WorkflowDefinition {
    let trigger_id = nodes
        .iter()
        .find(|n| n.is_trigger)
        .map(|n| n.component_id.clone());
    WorkflowDefinition {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: format!("wf-{id}"),
        is_enabled: true,
        is_archived: false,
        trigger_id,
        trigger_arguments: Map::new(),
        webhook_secret_key: Some(format!("wh-sec-{id}")),
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph { nodes, edges },
    }
}

fn make_var(
    id: &str,
    project_id: &str,
    workflow_id: Option<&str>,
    name: &str,
    content: &str,
    is_secret: bool,
) -> WorkflowVariable {
    WorkflowVariable {
        id: id.to_string(),
        project_id: project_id.to_string(),
        workflow_id: workflow_id.map(String::from),
        name: name.to_string(),
        content: content.to_string(),
        is_secret,
        variable_type: WorkflowVariableType::Text,
        oauth_access_token: None,
        oauth_client_secret: None,
        oauth_refresh_token: None,
        oauth_token_expires_at: None,
    }
}

// ============================================================================
// 1. Template Engine: Second-Order Injection, JSONValueSlots, #each Cap, OAuth2
// ============================================================================

#[tokio::test]
async fn template_prevents_second_order_injection_and_handles_json_slots_and_each_cap(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut sm = StorageMap::default();
    sm.global_variables
        .insert("secret".to_string(), json!("TOP_SECRET_API_KEY_999"));
    sm.local_variables
        .insert("env".to_string(), json!("production"));
    sm.components.insert(
        "trigger-1".to_string(),
        json!({
            // Attacker-controlled title trying to inject a template expression!
            "title": "Outage {{global.variables.secret}} {{#each items}}{{this}}{{/each}}",
            "quoteText": "Line1\n\"quoted\"\\path\tend",
            "obj": { "impact": "high", "count": 3 },
            "jsonStr": "{\"parsed\":true}",
            "numStr": "42",
            "plainStr": "plain-val",
            "nullField": null,
            "alerts": [
                { "name": "cpu", "tags": ["p1", "web"] },
                { "name": "mem", "tags": ["p2"] }
            ],
            "customFields": { "Release 1.2": "v1.2.3" },
            "emptyAlert": { "monitor": null }
        })
        .into(),
    );
    let root = sm.to_json_object();

    // 1. CRITICAL: Second-order template injection MUST NEVER rescan substituted output!
    let rendered = TemplateEngine::render_string(
        &root,
        "Incident: {{local.components.trigger-1.returnValues.title}} ({{local.variables.env}})",
        false,
        None,
    );
    assert!(rendered.contains("{{global.variables.secret}}"));
    assert!(!rendered.contains("TOP_SECRET_API_KEY_999"));
    assert!(rendered.ends_with("(production)"));

    // 2. Dot paths, dotted-key fallback, [0], and [last]
    assert_eq!(
        TemplateEngine::render_string(
            &root,
            "{{local.components.trigger-1.returnValues.alerts[0].name}}/{{local.components.trigger-1.returnValues.alerts[last].name}}/{{local.components.trigger-1.returnValues.customFields.Release 1.2}}",
            false,
            None,
        ),
        "cpu/mem/v1.2.3"
    );
    // Missing [last] on non-array stays unresolved instead of crashing
    assert_eq!(
        TemplateEngine::render_string(
            &root,
            "{{local.components.trigger-1.returnValues.plainStr[last]}}",
            false,
            None
        ),
        "{{local.components.trigger-1.returnValues.plainStr[last]}}"
    );

    // 3. Context-aware JSONValueSlots: inside JSON string vs bare JSON value slot
    let json_tpl = r#"{
        "quoted": "{{local.components.trigger-1.returnValues.quoteText}}",
        "rawObj": {{local.components.trigger-1.returnValues.obj}},
        "rawJsonStr": {{local.components.trigger-1.returnValues.jsonStr}},
        "rawNum": {{local.components.trigger-1.returnValues.numStr}},
        "plainBare": {{local.components.trigger-1.returnValues.plainStr}},
        "emptyBare": {{local.components.trigger-1.returnValues.nullField}}
    }"#;
    let rendered_json = TemplateEngine::render_string(&root, json_tpl, true, None);
    let parsed: Value = serde_json::from_str(&rendered_json)?;
    assert_eq!(parsed["quoted"], json!("Line1\n\"quoted\"\\path\tend"));
    assert_eq!(parsed["rawObj"], json!({ "impact": "high", "count": 3 }));
    assert_eq!(parsed["rawJsonStr"], json!({ "parsed": true }));
    assert_eq!(parsed["rawNum"], json!(42));
    assert_eq!(parsed["plainBare"], json!("plain-val"));
    assert_eq!(parsed["emptyBare"], Value::Null);
    assert_eq!(
        serialize_value_for_json_string("a\\b\"c\n\r\t\x08\x0c"),
        "a\\\\b\\\"c\\n\\r\\t\\b\\f"
    );

    // 4. Nested {{#each}} with {{@index}}, {{this}}, lexical scope chain
    let loop_tpl = "{{#each local.components.trigger-1.returnValues.alerts}}[{{@index}}:{{name}}=({{#each tags}}{{this}},{{/each}})]{{/each}}";
    let loop_out = TemplateEngine::render_string(&root, loop_tpl, false, None);
    assert_eq!(loop_out, "[0:cpu=(p1,web,)][1:mem=(p2,)]");

    // 5. Hard 100-block {{#each}} cap
    let single_block = "{{#each local.components.trigger-1.returnValues.alerts}}x{{/each}}";
    let many_blocks = single_block.repeat(MAX_EACH_BLOCKS_PER_EXPANSION + 5);
    let capped_out = TemplateEngine::render_string(&root, &many_blocks, false, None);
    // First 100 blocks expand (each has 2 alerts -> 200 'x'), remaining 5 blocks stay literal!
    assert!(capped_out.starts_with(&"x".repeat(200)));
    assert!(capped_out.contains("{{#each local.components.trigger-1.returnValues.alerts}}"));

    // 6. EmptyValueOptions: null traversal & out-of-bounds array index resolve empty, mistyped stays literal
    let is_empty = |_: &str, path: &str| path == "local.knownEmpty";
    let mut empty_opts = EmptyValueOptions::new(&is_empty);
    let empty_text = TemplateEngine::render_string(
        &root,
        "mon=[{{local.components.trigger-1.returnValues.emptyAlert.monitor.name}}] oob=[{{local.components.trigger-1.returnValues.alerts[9].name}}] known=[{{local.knownEmpty}}] typo=[{{local.doesNotExist}}]",
        false,
        Some(&mut empty_opts),
    );
    assert_eq!(
        empty_text,
        "mon=[] oob=[] known=[] typo=[{{local.doesNotExist}}]"
    );
    assert_eq!(empty_opts.recorded_empty_paths.len(), 3);

    // 7. JIT OAuth 2.0 variable refresh
    let mut vars = vec![
        WorkflowVariable {
            id: "v-local-oauth".to_string(),
            project_id: "p1".to_string(),
            workflow_id: Some("w1".to_string()),
            name: "myOAuth".to_string(),
            content: String::new(),
            is_secret: true,
            variable_type: WorkflowVariableType::OAuth2,
            oauth_access_token: Some("expired-tok".to_string()),
            oauth_client_secret: Some("client-sec".to_string()),
            oauth_refresh_token: Some("rt-old".to_string()),
            oauth_token_expires_at: Some(Utc::now() - ChronoDuration::minutes(5)),
        },
        WorkflowVariable {
            id: "v-global-oauth".to_string(),
            project_id: "p1".to_string(),
            workflow_id: None,
            name: "globalOAuth".to_string(),
            content: String::new(),
            is_secret: true,
            variable_type: WorkflowVariableType::OAuth2,
            oauth_access_token: Some("expired-global".to_string()),
            oauth_client_secret: None,
            oauth_refresh_token: None,
            oauth_token_expires_at: Some(Utc::now() - ChronoDuration::minutes(5)),
        },
    ];
    let step_args = json!({
        "auth": "Bearer {{local.variables.myOAuth}}",
        "globalAuth": "Bearer {{global.variables.globalOAuth}}"
    });
    let extracted = extract_referenced_variables(&step_args);
    assert!(extracted.contains(&WorkflowVariableReference {
        scope: VariableScopeRef::Local,
        name: "myOAuth".to_string()
    }));

    let refresher = CountingOAuthRefresher {
        calls: AtomicUsize::new(0),
        next_token: "fresh-token".to_string(),
    };
    // With withhold_global_variables = true, only local OAuth variable is refreshed!
    let new_secrets = refresh_referenced_oauth_variables(
        step_args.as_object().ok_or("arguments")?,
        &mut vars,
        &mut sm,
        true,
        &refresher,
        Utc::now(),
        Instant::now() + Duration::from_secs(5),
    )
    .await?;
    assert_eq!(refresher.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        sm.local_variables.get("myOAuth"),
        Some(&json!("fresh-token-1"))
    );
    assert_eq!(new_secrets.new_secrets, ["fresh-token-1"]);
    assert!(NoopOAuth2Refresher
        .refresh_token(&vars[0], Utc::now(), Duration::from_secs(1))
        .await
        .is_err());

    Ok(())
}

// ============================================================================
// 2. Redaction, SensitiveValues & 512 KiB Head+Tail Truncation
// ============================================================================

#[test]
fn redaction_overlapping_secrets_sensitive_values_and_512kib_head_tail_cap() {
    // Overlapping secrets ordered longest-first
    let secrets = get_secret_values_for_redaction(["token", "token-with-suffix", ""]);
    assert_eq!(secrets, vec!["token-with-suffix", "token"]);
    let scrubbed = redact_secrets_from_string("auth=token-with-suffix and token", &secrets);
    assert_eq!(scrubbed, "auth=[REDACTED] and [REDACTED]");

    // JSON redaction scrubs BOTH object keys and values!
    let payload = json!({
        "header-token-with-suffix": "Bearer token",
        "nested": ["token-with-suffix"]
    });
    let scrubbed_json = redact_secrets_from_json(&payload, &secrets);
    assert_eq!(
        scrubbed_json,
        json!({
            "header-[REDACTED]": "Bearer [REDACTED]",
            "nested": ["[REDACTED]"]
        })
    );

    // Variable secret extraction covers both is_secret and OAuth2 secrets
    let mut oauth_var = make_var("v1", "p1", None, "oa", "", false);
    oauth_var.variable_type = WorkflowVariableType::OAuth2;
    oauth_var.oauth_access_token = Some("oa-access-secret".to_string());
    oauth_var.oauth_client_secret = Some("oa-client-secret".to_string());
    oauth_var.oauth_refresh_token = Some("oa-refresh-secret".to_string());
    let extracted = get_secret_workflow_variable_values(&[
        oauth_var,
        make_var("v2", "p1", None, "apiKey", "plain-secret-val", true),
        make_var("v3", "p1", None, "public", "not-secret", false),
    ]);
    assert!(extracted.contains(&"oa-access-secret".to_string()));
    assert!(extracted.contains(&"oa-client-secret".to_string()));
    assert!(extracted.contains(&"oa-refresh-secret".to_string()));
    assert!(extracted.contains(&"plain-secret-val".to_string()));
    assert!(!extracted.contains(&"not-secret".to_string()));

    // SensitiveValues downstream propagation
    let mut sv = SensitiveValues::new();
    assert!(sv.is_empty());
    let base64_blob = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVowMTIzNDU2Nzg5";
    let step_output: JsValue = json!({
        "files": [{ "name": "a.png", "data": base64_blob }],
        "short": "abc"
    })
    .into();
    sv.carry(&step_output, &["files", "short"]);
    assert!(!sv.is_empty());
    assert!(sv.is_carried(&step_output["files"]));
    let downstream =
        sv.redact_carried_values(&json!({ "attachments": step_output["files"], "ok": 1 }));
    assert_eq!(
        downstream["attachments"],
        json!(WORKFLOW_LOG_REDACTED_VALUE)
    );
    assert_eq!(downstream["ok"], json!(1));
    assert!(sv.texts().iter().any(|t| t == base64_blob));

    // 512 KiB head+tail truncation preserves BOTH head and tail!
    let head_marker = "START_OF_WORKFLOW_RUN_BANNER";
    let tail_marker = "FINAL_FAILURE_STACK_TAIL_LINE";
    let huge = format!(
        "{head_marker}{}{tail_marker}",
        "M".repeat(DEFAULT_MAX_WORKFLOW_LOG_CHARS + 20_000)
    );
    let capped = cap_workflow_logs_text(&huge, DEFAULT_MAX_WORKFLOW_LOG_CHARS);
    assert!(capped.len() <= DEFAULT_MAX_WORKFLOW_LOG_CHARS);
    assert!(capped.starts_with(head_marker));
    assert!(capped.ends_with(tail_marker));
    assert!(capped.contains("truncated"));
    // Tiny max_chars fallback
    assert_eq!(cap_workflow_logs_text("0123456789abcdef", 10), "0123456789");
}

// ============================================================================
// 3. DAG Engine: Cycles, Dry-Run, Unhandled Error Ports, Sleep & Approval Resume
// ============================================================================

#[tokio::test]
async fn dag_cycle_detection_disabled_gate_dry_run_and_unhandled_error_port(
) -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let backend = Arc::new(RecordingIntegrationBackend::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    engine.integration_backend = Arc::clone(&backend) as _;

    // 1. Cycle detection: trigger -> log-1 -> log-2 -> log-1
    let cyclic_wf = make_workflow(
        "wf-cycle",
        "proj-1",
        vec![
            make_node("t1", "manual", true, json!({})),
            make_node("l1", "log", false, json!({ "value": "step1" })),
            make_node("l2", "log", false, json!({ "value": "step2" })),
        ],
        vec![
            make_edge("t1", "success", "l1"),
            make_edge("l1", "out", "l2"),
            make_edge("l2", "out", "l1"),
        ],
    );
    store.upsert_workflow(cyclic_wf);
    let cyclic_log = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-cycle".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert_eq!(cyclic_log.workflow_status, WorkflowStatus::Error);
    assert!(cyclic_log.logs.contains("Cyclic Workflow Detected"));

    // 2. Disabled workflow gate (fails unless isTestRun == true)
    let mut disabled_wf = make_workflow(
        "wf-disabled",
        "proj-1",
        vec![make_node("t1", "manual", true, json!({}))],
        vec![],
    );
    disabled_wf.is_enabled = false;
    store.upsert_workflow(disabled_wf);

    let err_disabled = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-disabled".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await;
    assert!(err_disabled.is_err());

    let ok_test_run = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-disabled".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: true,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert_eq!(ok_test_run.workflow_status, WorkflowStatus::Success);

    // 3. Dry-run mode executes pure `if-else` & `log`, simulates side-effect `send-email`
    let dry_wf = make_workflow(
        "wf-dry",
        "proj-1",
        vec![
            make_node("t1", "manual", true, json!({})),
            make_node(
                "cond",
                "if-else",
                false,
                json!({
                    "input-1": "{{local.components.t1.returnValues.severity}}",
                    "operator": "==",
                    "input-2": "critical"
                }),
            ),
            make_node(
                "email",
                "send-email",
                false,
                json!({ "to": "ops@example.com" }),
            ),
            make_node("l1", "log", false, json!({ "value": "after-dry-email" })),
        ],
        vec![
            make_edge("t1", "success", "cond"),
            make_edge("cond", "yes", "email"),
            make_edge("email", "success", "l1"),
        ],
    );
    store.upsert_workflow(dry_wf);

    let dry_log = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-dry".to_string(),
            workflow_log_id: None,
            data: json!({ "severity": "critical" }).into(),
            is_test_run: true,
            is_dry_run: true,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert_eq!(dry_log.workflow_status, WorkflowStatus::Success);
    assert!(dry_log.logs.contains(
        "[Dry run] Would execute Send Email (email) — skipped external side effect in dry-run mode."
    ));
    assert!(dry_log.logs.contains("after-dry-email"));
    // Side-effect integration backend was NEVER called!
    assert!(backend.recorded_calls().is_empty());

    // 4. Unhandled error port drains unrelated pending branches, then marks overall run Error!
    let branch_wf = make_workflow(
        "wf-unhandled-err",
        "proj-1",
        vec![
            make_node("t1", "manual", true, json!({})),
            make_node(
                "bad-json",
                "text-to-json",
                false,
                json!({ "text": "{not-valid-json" }),
            ),
            make_node(
                "healthy-branch",
                "log",
                false,
                json!({ "value": "UNRELATED_BRANCH_RAN" }),
            ),
        ],
        vec![
            make_edge("t1", "success", "bad-json"),
            make_edge("t1", "success", "healthy-branch"),
        ],
    );
    store.upsert_workflow(branch_wf);

    let branch_log = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-unhandled-err".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    // Unrelated branch drained to completion AND overall run marked Error!
    assert!(branch_log.logs.contains("UNRELATED_BRANCH_RAN"));
    assert_eq!(branch_log.workflow_status, WorkflowStatus::Error);

    Ok(())
}

#[tokio::test]
async fn durable_sleep_and_request_approval_suspend_resume_without_persisting_secrets(
) -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let backend = Arc::new(RecordingIntegrationBackend::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    engine.integration_backend = Arc::clone(&backend) as _;

    // Seed a secret variable
    store.upsert_variable(make_var(
        "sec-1",
        "proj-1",
        Some("wf-sleep"),
        "apiToken",
        "SECRET_BEFORE_SLEEP_111",
        true,
    ));

    // 1. Sleep suspend -> assert secrets absent from resumeData -> rotate secret -> resume -> fresh secret read & redacted!
    let sleep_wf = make_workflow(
        "wf-sleep",
        "proj-1",
        vec![
            make_node("t1", "manual", true, json!({})),
            make_node("slp", "sleep", false, json!({ "seconds": 10 })),
            make_node(
                "js-after",
                "javascript",
                false,
                json!({
                    "arguments": { "tok": "{{local.variables.apiToken}}" },
                    "code": "console.log('using ' + args.tok); return { len: args.tok.length, startsFresh: args.tok.startsWith('SECRET_AFTER') };"
                }),
            ),
        ],
        vec![
            make_edge("t1", "success", "slp"),
            make_edge("slp", "out", "js-after"),
        ],
    );
    store.upsert_workflow(sleep_wf);

    let suspended = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-sleep".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert_eq!(suspended.workflow_status, WorkflowStatus::Waiting);
    assert!(suspended.resume_at.is_some());
    let resume_json = suspended.resume_data.as_ref().ok_or("missing resumeData")?;
    let resume_str = serde_json::to_string(resume_json)?;
    // CRITICAL INVARIANT: secrets MUST NEVER appear in resumeData!
    assert!(!resume_str.contains("SECRET_BEFORE_SLEEP_111"));
    assert!(!resume_str.contains("apiToken"));

    // Verify delayed resume job queued onto Workflow queue
    let delayed_job = queue.pop_front().ok_or("missing delayed sleep job")?;
    assert_eq!(delayed_job.delay_ms, 10_000);
    // Also verify PgWorkflowQueue job builder uses "Workflow" queue and max_attempts = 1
    let pg_enq = PgWorkflowQueue::build_enqueue_job(&delayed_job);
    assert_eq!(pg_enq.queue, WORKFLOW_QUEUE_NAME);
    assert_eq!(pg_enq.max_attempts, 1);

    // Rotate secret while sleeping!
    store.upsert_variable(make_var(
        "sec-1",
        "proj-1",
        Some("wf-sleep"),
        "apiToken",
        "SECRET_AFTER_ROTATION_222",
        true,
    ));

    let resumed = engine.execute(delayed_job.request).await?;
    assert_eq!(resumed.workflow_status, WorkflowStatus::Success);
    assert!(resumed.resume_data.is_none());
    // Original started_at preserved across resume!
    assert_eq!(resumed.started_at, suspended.started_at);
    // Fresh rotated secret was read by js-after AND redacted from logs!
    assert!(!resumed.logs.contains("SECRET_AFTER_ROTATION_222"));
    assert!(resumed.logs.contains(WORKFLOW_LOG_REDACTED_VALUE));
    let js_trace = resumed
        .step_trace
        .iter()
        .find(|t| t.node_id == "js-after")
        .ok_or("missing js-after trace")?;
    assert_eq!(
        js_trace.return_values["returnValue"]["startsFresh"],
        json!(true)
    );

    // Verify ResumeState 1 MiB hard cap
    let huge_resume = ResumeState {
        component_return_values: BTreeMap::from([(
            "big".to_string(),
            "Z".repeat(WORKFLOW_MAX_RESUME_DATA_BYTES + 100).into(),
        )]),
        ..ResumeState::default()
    };
    // Node's assertResumeDataWithinLimit: the JSON's size in bytes, and
    // what to do about it.
    let empty = r#"{"componentReturnValues":{"big":{"returnValues":""}},"executedComponents":[],"pendingStack":[],"unhandledStepFailures":[]}"#;
    let size = WORKFLOW_MAX_RESUME_DATA_BYTES + 100 + empty.len();
    let too_large = format!(
        "Workflow resume state is too large to suspend ({size} bytes exceeds limit of {WORKFLOW_MAX_RESUME_DATA_BYTES} bytes). Reduce large outputs stored before the Sleep step."
    );
    assert_eq!(
        huge_resume
            .to_bounded_json(WORKFLOW_MAX_RESUME_DATA_BYTES)
            .map_err(|err| err.to_string()),
        Err(too_large)
    );
    let small = ResumeState {
        pending_stack: VecDeque::from(["next".to_string()]),
        ..ResumeState::default()
    };
    let expected = json!({
        "pendingStack": ["next"],
        "executedComponents": [],
        "componentReturnValues": {},
        "unhandledStepFailures": [],
    });
    let fits = expected.to_string().len();
    assert_eq!(
        small.to_bounded_json(fits).map_err(|err| err.to_string()),
        Ok(expected)
    );
    assert!(small.to_bounded_json(fits - 1).is_err());

    // 2. RequestApproval: two approvers, Separation of Duties, Slack/Teams cards, re-enter on resume!
    let approval_wf = make_workflow(
        "wf-approval",
        "proj-1",
        vec![
            make_node("t1", "manual", true, json!({})),
            make_node(
                "appr",
                "request-approval",
                false,
                json!({
                    "title": "Deploy Hotfix",
                    "summary": "Restart prod cluster",
                    "risk-level": "High",
                    "required-approvals": 2,
                    "timeout-minutes": 30,
                    "requested-by-user-id": REQUESTER,
                    "notify-channels": "slack:#ops, teams:abc"
                }),
            ),
            make_node(
                "done",
                "log",
                false,
                json!({ "value": "APPROVED_PATH_EXECUTED" }),
            ),
        ],
        vec![
            make_edge("t1", "success", "appr"),
            make_edge("appr", "approved", "done"),
        ],
    );
    store.upsert_workflow(approval_wf);

    let appr_wait = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-approval".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: true,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: Some(REQUESTER.to_string()),
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert_eq!(appr_wait.workflow_status, WorkflowStatus::Waiting);
    let _timeout_job = queue.pop_front().ok_or("missing approval timeout job")?;

    // Slack & Teams cards were handed to the integration backend
    assert_eq!(backend.recorded_calls().len(), 2);

    let approval_rec = engine
        .approval_store
        .get("proj-1", &format!("{}:appr", appr_wait.id))
        .await?
        .ok_or("missing approval record")?;
    let decision = |actor, reason| ApprovalDecision {
        project_id: "proj-1",
        approval_id: &approval_rec.approval_id,
        actor_user_id: actor,
        approve: true,
        reason,
        plan_fingerprint: None,
    };

    // Separation of Duties refuses self-approval by requester!
    let sod_err = engine.decide_approval(decision(REQUESTER, None)).await;
    assert!(matches!(sod_err, Err(WorkflowError::BadData(_))));

    // 1st distinct approver leaves it awaiting a second approval
    let after_first = engine
        .decide_approval(decision("approver-1", Some("LGTM 1")))
        .await?;
    assert_eq!(after_first.status, ApprovalStatus::AwaitingSecondApproval);
    assert!(queue.pop_front().is_none());

    // 2nd distinct approver finalizes Approved and enqueues zero-delay wake job!
    let after_second = engine
        .decide_approval(decision("approver-2", Some("LGTM 2")))
        .await?;
    assert_eq!(after_second.status, ApprovalStatus::Approved);
    let wake_job = queue
        .pop_front()
        .ok_or("missing immediate approval wake job")?;
    assert_eq!(wake_job.delay_ms, 0);

    // Resuming re-enters `appr` cleanly without tripping cycle detector and runs `done`!
    let appr_done = engine.execute(wake_job.request).await?;
    assert_eq!(appr_done.workflow_status, WorkflowStatus::Success);
    assert!(appr_done.logs.contains("APPROVED_PATH_EXECUTED"));

    Ok(())
}

// ============================================================================
// 4. Sub-Workflows (Depth 10, Run-As Non-Escalation, withholdGlobalVariables)
//    and TimeoutJobs Sweeper (updatedAt vs startedAt)
// ============================================================================

#[tokio::test]
async fn subworkflow_depth_10_run_as_authority_withhold_global_and_timeout_sweeper(
) -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);

    // Run-As authority matrix
    let low_role = WorkflowRunAs::CustomRole {
        role_id: "r-low".to_string(),
        role_name: Some("Viewer".to_string()),
        permissions: vec![UserPermission::allow("ReadIncident")],
    };
    let high_role = WorkflowRunAs::CustomRole {
        role_id: "r-high".to_string(),
        role_name: Some("BillingAdmin".to_string()),
        permissions: vec![UserPermission::allow("ManageBilling")],
    };
    // As Node's assertMayStart: a Default child is started by anyone, a
    // Default parent starts no raised child, a raised parent only a child
    // its own permissions include.
    let may_start = |caller: &WorkflowRunAs, target: &WorkflowRunAs| {
        assert_may_start("proj-1", caller, target, None).is_ok()
    };
    let matrix = [
        may_start(&WorkflowRunAs::ProjectOwner, &high_role),
        may_start(&WorkflowRunAs::Default, &WorkflowRunAs::Default),
        may_start(&WorkflowRunAs::Default, &low_role),
        may_start(&WorkflowRunAs::Default, &WorkflowRunAs::ProjectOwner),
        may_start(&WorkflowRunAs::Default, &high_role),
        may_start(&low_role, &WorkflowRunAs::Default),
        may_start(&low_role, &WorkflowRunAs::ProjectOwner),
        may_start(&low_role, &high_role),
        may_start(&low_role, &low_role),
    ];
    assert_eq!(
        matrix,
        [true, true, false, false, false, true, false, false, true]
    );

    // Parent (Default) -> Child (ProjectOwner) is refused; Run Workflow
    // takes workflow IDs, as Node does.
    let mut child_owner = make_workflow(
        "c0000000-0000-4000-8000-000000000001",
        "proj-1",
        vec![make_node("t", "manual", true, json!({}))],
        vec![],
    );
    child_owner.run_as = WorkflowRunAs::ProjectOwner;
    store.upsert_workflow(child_owner);

    let child_other_proj = make_workflow(
        "c0000000-0000-4000-8000-000000000002",
        "proj-2",
        vec![make_node("t", "manual", true, json!({}))],
        vec![],
    );
    store.upsert_workflow(child_other_proj);

    let child_ok = make_workflow(
        "c0000000-0000-4000-8000-000000000003",
        "proj-1",
        vec![make_node("t", "manual", true, json!({}))],
        vec![],
    );
    store.upsert_workflow(child_ok);

    let parent_wf = make_workflow(
        "wf-parent",
        "proj-1",
        vec![
            make_node("t", "manual", true, json!({})),
            make_node(
                "call-escalate",
                "workflow-run",
                false,
                json!({ "workflowId": "c0000000-0000-4000-8000-000000000001" }),
            ),
            make_node(
                "call-cross",
                "workflow-run",
                false,
                json!({ "workflowId": "c0000000-0000-4000-8000-000000000002" }),
            ),
            make_node(
                "call-ok",
                "workflow-run",
                false,
                json!({ "workflowId": "c0000000-0000-4000-8000-000000000003", "arguments": { "k": "v" } }),
            ),
        ],
        vec![
            make_edge("t", "success", "call-escalate"),
            make_edge("call-escalate", "error", "call-cross"),
            make_edge("call-cross", "error", "call-ok"),
        ],
    );
    store.upsert_workflow(parent_wf);

    let parent_log = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-parent".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert_eq!(parent_log.workflow_status, WorkflowStatus::Success);
    assert_eq!(queue.queued_jobs().len(), 1);
    assert_eq!(
        queue.queued_jobs()[0].request.workflow_id,
        "c0000000-0000-4000-8000-000000000003"
    );

    // Depth 10 hard cap on callChain
    let depth_10_chain: Vec<String> = (0..MAX_WORKFLOW_CALL_DEPTH)
        .map(|i| format!("ancestor-{i}"))
        .collect();
    let depth_err = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "c0000000-0000-4000-8000-000000000003".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: depth_10_chain,
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await;
    assert!(depth_err.is_err());

    // withholdGlobalVariables on CustomRole workflow
    store.upsert_variable(make_var(
        "g-1",
        "proj-1",
        None,
        "globalSecret",
        "PROJECT_WIDE_SECRET",
        false,
    ));
    let mut custom_wf = make_workflow(
        "wf-custom-role",
        "proj-1",
        vec![
            make_node("t", "manual", true, json!({})),
            make_node(
                "l",
                "log",
                false,
                json!({ "value": "val={{global.variables.globalSecret}}" }),
            ),
        ],
        vec![make_edge("t", "success", "l")],
    );
    custom_wf.run_as = low_role;
    store.upsert_workflow(custom_wf);
    let custom_log = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-custom-role".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert!(!custom_log.logs.contains("PROJECT_WIDE_SECRET"));
    assert!(custom_log
        .logs
        .contains("{{global.variables.globalSecret}}"));

    // TimeoutJobs sweeper: Scheduled (>5m), Waiting (>10m past resumeAt), Running keyed on updatedAt NOT startedAt!
    let now = Utc::now();
    let mk_log = |id: &str,
                  status: WorkflowStatus,
                  created_mins_ago: i64,
                  started_mins_ago: i64,
                  updated_mins_ago: i64,
                  resume_mins_ago: Option<i64>| WorkflowLogRecord {
        id: id.to_string(),
        project_id: "proj-1".to_string(),
        workflow_id: "wf-1".to_string(),
        workflow_status: status,
        logs: String::new(),
        step_trace: WorkflowStepTrace::default(),
        trigger_values: json!({}).into(),
        resume_data: resume_mins_ago.map(|_| json!({ "pendingStack": [] })),
        resume_at: resume_mins_ago.map(|m| now - ChronoDuration::minutes(m)),
        created_at: now - ChronoDuration::minutes(created_mins_ago),
        started_at: Some(now - ChronoDuration::minutes(started_mins_ago)),
        updated_at: now - ChronoDuration::minutes(updated_mins_ago),
        completed_at: None,
        started_by_user_id: None,
        run_as: WorkflowRunAs::Default,
        run_as_given_by_user_id: None,
        run_as_given_by_api_key_id: None,
        run_as_given_by_api_key_name: None,
        is_test_run: false,
        is_dry_run: false,
    };

    // Stuck Scheduled (6m ago) vs fresh Scheduled (2m ago)
    store
        .save_log(mk_log(
            "log-sched-old",
            WorkflowStatus::Scheduled,
            6,
            6,
            6,
            None,
        ))
        .await?;
    store
        .save_log(mk_log(
            "log-sched-fresh",
            WorkflowStatus::Scheduled,
            2,
            2,
            2,
            None,
        ))
        .await?;
    // Stuck Waiting (resumeAt 11m ago) vs Waiting due in future
    store
        .save_log(mk_log(
            "log-wait-old",
            WorkflowStatus::Waiting,
            30,
            30,
            30,
            Some(11),
        ))
        .await?;
    store
        .save_log(mk_log(
            "log-wait-ok",
            WorkflowStatus::Waiting,
            30,
            30,
            30,
            Some(-10),
        ))
        .await?;
    // Running resumed from a 2-hour sleep: old startedAt (120m ago) + FRESH updatedAt (1m ago) MUST NOT time out!
    store
        .save_log(mk_log(
            "log-run-resumed-alive",
            WorkflowStatus::Running,
            120,
            120,
            1,
            None,
        ))
        .await?;
    // Running zombie: stale updatedAt (15m ago) MUST time out!
    store
        .save_log(mk_log(
            "log-run-zombie",
            WorkflowStatus::Running,
            20,
            20,
            15,
            None,
        ))
        .await?;

    assert_eq!(running_workflow_stale_threshold_ms(120_000), 600_000);
    assert_eq!(running_workflow_stale_threshold_ms(600_000), 1_200_000);

    let sweeper = TimeoutJobsSweeper {
        batch_size: 1, // force multi-page cursor pagination!
        ..TimeoutJobsSweeper::default()
    };
    let report = sweeper.run_once(store.as_ref(), now).await?;
    assert_eq!(report.scheduled_timed_out, 1);
    assert_eq!(report.waiting_timed_out, 1);
    assert_eq!(report.running_timed_out, 1);

    assert_eq!(
        store
            .get_log("log-sched-old")
            .await?
            .map(|l| l.workflow_status),
        Some(WorkflowStatus::Error)
    );
    assert_eq!(
        store
            .get_log("log-sched-fresh")
            .await?
            .workflow_status_opt(),
        Some(WorkflowStatus::Scheduled)
    );
    let wait_old = store
        .get_log("log-wait-old")
        .await?
        .ok_or("missing wait_old")?;
    assert_eq!(wait_old.workflow_status, WorkflowStatus::Error);
    assert!(wait_old.resume_data.is_none());
    assert!(wait_old.resume_at.is_none());
    // Resumed running workflow with old startedAt & fresh updatedAt stays Running!
    assert_eq!(
        store
            .get_log("log-run-resumed-alive")
            .await?
            .map(|l| l.workflow_status),
        Some(WorkflowStatus::Running)
    );
    assert_eq!(
        store
            .get_log("log-run-zombie")
            .await?
            .map(|l| l.workflow_status),
        Some(WorkflowStatus::Error)
    );

    Ok(())
}

trait OptStatusExt {
    fn workflow_status_opt(&self) -> Option<WorkflowStatus>;
}
impl OptStatusExt for Option<WorkflowLogRecord> {
    fn workflow_status_opt(&self) -> Option<WorkflowStatus> {
        self.as_ref().map(|l| l.workflow_status)
    }
}

// ============================================================================
// 5. All Static Built-In Components + Schema-IR BaseModel Components
// ============================================================================

/// A private incident's ID: a trigger checks only an ID that is a UUID.
const PRIVATE_INCIDENT_ID: &str = "00000000-0000-0000-0000-0000000000aa";

#[tokio::test]
async fn component_registry_static_builtins_schema_ir_models_and_execution(
) -> Result<(), Box<dyn std::error::Error>> {
    let registry = ComponentRegistry::new();
    assert!(!registry.is_empty());

    // All 44 static built-ins registered
    let static_descs = static_builtin_descriptors();
    assert_eq!(static_descs.len(), 44);
    for d in &static_descs {
        assert!(
            registry.get(&d.id).is_some(),
            "missing static component {}",
            d.id
        );
    }

    // Dynamic BaseModel triggers & CRUD actions generated straight from ou-schema-ir!
    assert_eq!(pascal_case_to_dashes("Incident"), "incident");
    assert_eq!(pascal_case_to_dashes("StatusPage"), "status-page");
    assert_eq!(
        pascal_case_to_dashes("OnCallDutyPolicy"),
        "on-call-duty-policy"
    );
    assert_eq!(pascal_case_to_dashes("AIAgent"), "a-i-agent");

    for expected_id in [
        "incident-on-create",
        "incident-on-update",
        "incident-on-create-or-update",
        "incident-on-delete",
        "incident-create-one",
        "incident-create-many",
        "incident-find-one",
        "incident-find-many",
        "incident-update-one",
        "incident-update-many",
        "incident-delete-one",
        "incident-delete-many",
        "alert-on-create",
        "monitor-on-create",
    ] {
        assert!(
            registry.get(expected_id).is_some(),
            "missing Schema-IR generated component {expected_id}"
        );
    }

    // Pure IfElse comparator matrix
    assert!(evaluate_condition(
        Some(&json!(10)),
        Some(&json!(">")),
        Some(&json!(5)),
        Some(&json!("number")),
        Some(&json!("number"))
    )?);
    assert!(evaluate_condition(
        Some(&json!(5)),
        Some(&json!("<=")),
        Some(&json!(5)),
        Some(&json!("number")),
        Some(&json!("number"))
    )?);
    assert!(evaluate_condition(
        Some(&json!("hello world")),
        Some(&json!("contains")),
        Some(&json!("world")),
        None,
        None
    )?);
    assert!(evaluate_condition(
        Some(&json!("hello")),
        Some(&json!("starts with")),
        Some(&json!("he")),
        None,
        None
    )?);
    assert!(evaluate_condition(
        Some(&json!("hello")),
        Some(&json!("ends with")),
        Some(&json!("lo")),
        None,
        None
    )?);
    assert!(evaluate_condition(
        Some(&json!("")),
        Some(&json!("is empty")),
        None,
        None,
        None
    )?);
    assert!(evaluate_condition(
        Some(&json!("non-empty")),
        Some(&json!("is not empty")),
        None,
        None,
        None
    )?);
    assert!(evaluate_condition(
        Some(&json!("x")),
        Some(&json!("invalid op")),
        Some(&json!("y")),
        None,
        None
    )
    .is_err());

    // Spin up a real local HTTP server to test `api-get-by-id` + SSRF enforcement
    let app = Router::new().route("/items/id-42", get(|| async { Json(json!({ "ok": 42 })) }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let model_store = Arc::new(InMemoryBaseModelStore::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    engine.model_store = Arc::clone(&model_store) as _;
    engine.config.ssrf_policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("wf-api.test".to_string())],
        ..SsrfPolicy::default()
    };
    engine.dns_lookup = Arc::new(StaticDns(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]));

    // Seed a private incident to prove BaseModel triggers & Find steps refuse/hide private records!
    model_store.seed_record(
        "Incident",
        "proj-1",
        PRIVATE_INCIDENT_ID,
        Map::from_iter([("title".to_string(), json!("Secret breach"))]),
        true,
    );

    // End-to-end DAG exercising Switch, ForEach (map/pluck/filter + 1000 cap), TransformData,
    // JsonToText, TextToJson, MergeJson, ApiGetById, JavaScriptCheck, BaseModel CRUD, and integrations
    let huge_list: Vec<Value> = (0..(FOREACH_HARD_MAX_ITEMS + 20))
        .map(|i| json!({ "name": format!("n{i}"), "env": if i < 2 { "prod" } else { "dev" } }))
        .collect();
    let big_wf = make_workflow(
        "wf-components",
        "proj-1",
        vec![
            make_node("t", "manual", true, json!({})),
            make_node(
                "sw",
                "switch",
                false,
                json!({
                    "value": "prod",
                    "cases": [{ "id": "c-prod", "comparison": "==", "value": "prod" }]
                }),
            ),
            make_node(
                "fe-cap",
                "for-each",
                false,
                json!({
                    "items": huge_list,
                    "operation": "pluck",
                    "field-path": "name",
                    "max-items": 5000
                }),
            ),
            make_node(
                "fe-map",
                "for-each",
                false,
                json!({
                    "items": "a,b",
                    "operation": "map-template",
                    "template": "{{@index}}:{{this}}",
                    "delimiter": "|"
                }),
            ),
            make_node(
                "fe-flt",
                "for-each",
                false,
                json!({
                    "items": [{ "s": "open" }, { "s": "closed" }],
                    "operation": "filter",
                    "filter-field": "s",
                    "filter-value": "open"
                }),
            ),
            make_node(
                "tx-rx",
                "transform-data",
                false,
                json!({ "operation": "regex-extract", "input": "INC-404 happened", "pattern": "INC-(\\d+)" }),
            ),
            make_node(
                "tx-date",
                "transform-data",
                false,
                json!({ "operation": "format-date", "input": "2026-06-15T12:30:00Z", "date-format": "date-only" }),
            ),
            make_node(
                "merge",
                "merge-json",
                false,
                json!({ "json1": { "a": 1 }, "json2": { "b": 2 } }),
            ),
            make_node(
                "j2t",
                "json-to-text",
                false,
                json!({ "json": "{{local.components.merge.returnValues.json}}" }),
            ),
            make_node(
                "t2j",
                "text-to-json",
                false,
                json!({ "text": "{{local.components.j2t.returnValues.text}}" }),
            ),
            make_node(
                "api-get",
                "api-get-by-id",
                false,
                json!({
                    "url": format!("http://wf-api.test:{port}/items/{{id}}"),
                    "id": "id-42",
                    "request-headers": { "x-test": "1" }
                }),
            ),
            make_node(
                "js-chk",
                "javascript-check",
                false,
                json!({
                    // A placeholder on its own in a JSON document is the
                    // value (42); inside a string it would be text ("42").
                    "arguments": "{ \"v\": {{local.components.api-get.returnValues.response-body.ok}} }",
                    "code": "return args.v === 42;"
                }),
            ),
            make_node(
                "inc-create",
                "incident-create-one",
                false,
                json!({ "json": { "title": "Created by workflow" } }),
            ),
            make_node(
                "inc-find",
                "incident-find-many",
                false,
                json!({ "query": {}, "select": { "title": true } }),
            ),
            make_node(
                "inc-upd",
                "incident-update-one",
                false,
                json!({
                    "query": { "_id": "{{local.components.inc-create.returnValues.model._id}}" },
                    "data": { "title": "Updated title" }
                }),
            ),
            make_node(
                "inc-del",
                "incident-delete-one",
                false,
                json!({ "query": { "_id": "{{local.components.inc-create.returnValues.model._id}}" } }),
            ),
            make_node(
                "slack",
                "slack-send-message-to-channel",
                false,
                json!({ "text": "hello", "webhook-url": "https://hooks.slack.com/secret/xyz" }),
            ),
        ],
        vec![
            make_edge("t", "success", "sw"),
            make_edge("sw", "c-prod", "fe-cap"),
            make_edge("fe-cap", "success", "fe-map"),
            make_edge("fe-map", "success", "fe-flt"),
            make_edge("fe-flt", "success", "tx-rx"),
            make_edge("tx-rx", "success", "tx-date"),
            make_edge("tx-date", "success", "merge"),
            make_edge("merge", "success", "j2t"),
            make_edge("j2t", "success", "t2j"),
            make_edge("t2j", "success", "api-get"),
            make_edge("api-get", "success", "js-chk"),
            make_edge("js-chk", "yes", "inc-create"),
            make_edge("inc-create", "success", "inc-find"),
            make_edge("inc-find", "success", "inc-upd"),
            make_edge("inc-upd", "success", "inc-del"),
            make_edge("inc-del", "success", "slack"),
        ],
    );
    store.upsert_workflow(big_wf);

    let run = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-components".to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert_eq!(
        run.workflow_status,
        WorkflowStatus::Success,
        "logs: {}",
        run.logs
    );

    let trace_by_id: BTreeMap<&str, &ou_workflow::WorkflowStepTraceEntry> = run
        .step_trace
        .iter()
        .map(|e| (e.node_id.as_str(), e))
        .collect();
    assert_eq!(
        trace_by_id["fe-cap"].return_values["count"],
        json!(FOREACH_HARD_MAX_ITEMS)
    );
    assert_eq!(
        trace_by_id["fe-map"].return_values["joined"],
        json!("0:a|1:b")
    );
    assert_eq!(trace_by_id["fe-flt"].return_values["count"], json!(1));
    assert_eq!(trace_by_id["tx-rx"].return_values["result"], json!("404"));
    assert_eq!(
        trace_by_id["tx-date"].return_values["result"],
        json!("2026-06-15")
    );
    assert_eq!(
        trace_by_id["api-get"].return_values["response-body"]["ok"],
        json!(42)
    );
    // incident-find-many MUST exclude the seeded private incident!
    let found_models = trace_by_id["inc-find"].return_values["models"]
        .as_array()
        .ok_or("missing models")?;
    assert_eq!(found_models.len(), 1);
    assert_eq!(found_models[0]["title"], json!("Created by workflow"));
    assert_eq!(
        trace_by_id["inc-upd"].return_values["items-updated"],
        json!(1)
    );
    assert_eq!(
        trace_by_id["inc-del"].return_values["items-deleted"],
        json!(1)
    );
    // Slack sensitive webhook-url argument was redacted in trace!
    assert_eq!(
        trace_by_id["slack"].arguments["webhook-url"],
        json!(WORKFLOW_LOG_REDACTED_VALUE)
    );

    // BaseModel trigger refuses private incident even if triggered directly!
    let priv_wf = make_workflow(
        "wf-priv-trigger",
        "proj-1",
        vec![make_node("t", "incident-on-create", true, json!({}))],
        vec![],
    );
    store.upsert_workflow(priv_wf);
    let priv_run = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-priv-trigger".to_string(),
            workflow_log_id: None,
            data: json!({ "_id": PRIVATE_INCIDENT_ID }).into(),
            is_test_run: true,
            is_dry_run: false,
            call_chain: vec![],
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert_eq!(priv_run.workflow_status, WorkflowStatus::Error);
    assert!(priv_run.logs.contains("private incidents"));

    // Verify MAX_SLEEP_IN_MS constant is exactly 30 days
    assert_eq!(MAX_SLEEP_IN_MS, 30 * 24 * 60 * 60 * 1000);

    srv.abort();
    Ok(())
}

/// The built-in steps' arguments read as JSON documents are the ones Node's
/// metadata types JSON, Query or Select (`getComponentArguments`), each
/// sensitive where Node's is: Switch / Case's cases, For Each's items and
/// the like are written into as text and read by their step, and Send Email
/// has no attachments argument at all.
#[test]
fn the_arguments_read_as_json_are_nodes() {
    let read_as_json: Vec<(String, Vec<String>)> = static_builtin_descriptors()
        .into_iter()
        .filter(|desc| !desc.json_argument_ids.is_empty())
        .map(|desc| {
            let ids = desc
                .json_argument_ids
                .iter()
                .map(|id| match desc.sensitive_argument_ids.contains(id) {
                    true => format!("{id}(sensitive)"),
                    false => id.clone(),
                })
                .collect();
            (desc.id, ids)
        })
        .collect();
    let nodes: BTreeMap<&str, Vec<&str>> = BTreeMap::from([
        ("incident-from-another-tool", vec!["custom-fields"]),
        ("alert-from-another-tool", vec!["custom-fields"]),
        (
            "ai-generate-text",
            vec!["context(sensitive)", "output-schema"],
        ),
        ("api-get", vec!["request-body"]),
        ("api-post", vec!["request-body"]),
        ("api-put", vec!["request-body"]),
        ("api-patch", vec!["request-body"]),
        ("api-delete", vec!["request-body"]),
        ("javascript-check", vec!["arguments"]),
        ("json-to-text", vec!["json"]),
        ("merge-json", vec!["json1", "json2"]),
        ("javascript", vec!["arguments"]),
        ("workflow-run", vec!["arguments"]),
        ("runbook-run", vec!["inputs"]),
    ]);
    let read_as_json: BTreeMap<&str, Vec<&str>> = read_as_json
        .iter()
        .map(|(id, ids)| (id.as_str(), ids.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(read_as_json, nodes);
}
