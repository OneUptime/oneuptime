//! OAuth 2.0 variables as a run sees them: what the run's log says about
//! each token a step needs, the cached token a step goes on with when a
//! refresh fails before it expired, and the step failing with Node's
//! message when no token will do.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, OAuth2TokenRefresher,
    OAuth2TokenUpdate, WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowError,
    WorkflowGraph, WorkflowLogRecord, WorkflowNode, WorkflowRunAs, WorkflowStatus,
    WorkflowVariable, WorkflowVariableType,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const CACHED_TOKEN: &str = "cached-token-4f1c9a";
const FRESH_TOKEN: &str = "fresh-token-8e2d7b";
const REFUSAL: &str = "The identity provider said no.";

/// An identity provider that always gives the same answer.
#[derive(Debug)]
struct Provider(Result<OAuth2TokenUpdate, String>);

#[async_trait]
impl OAuth2TokenRefresher for Provider {
    async fn refresh_token(
        &self,
        _variable: &WorkflowVariable,
        _accept_token_refreshed_at_or_after: DateTime<Utc>,
        _timeout: Duration,
    ) -> Result<OAuth2TokenUpdate, WorkflowError> {
        self.0.clone().map_err(WorkflowError::BadData)
    }
}

fn node(id: &str, component_id: &str, is_trigger: bool, arguments: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger,
        arguments: arguments.as_object().cloned().unwrap_or_default(),
        title: Some(id.to_string()),
    }
}

/// A run of a workflow whose one step reads `{{local.variables.tok}}`, an
/// OAuth 2.0 variable holding a cached token that expires at
/// `cached_token_expires_at`.
async fn run(
    cached_token_expires_at: DateTime<Utc>,
    provider: Provider,
) -> Result<WorkflowLogRecord, WorkflowError> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, queue as _);
    engine.oauth_refresher = Arc::new(provider);
    store.upsert_variable(WorkflowVariable {
        id: "var-1".to_string(),
        project_id: "proj-1".to_string(),
        workflow_id: Some("wf-oauth".to_string()),
        name: "tok".to_string(),
        content: String::new(),
        is_secret: true,
        variable_type: WorkflowVariableType::OAuth2,
        oauth_access_token: Some(CACHED_TOKEN.to_string()),
        oauth_client_secret: None,
        oauth_refresh_token: None,
        oauth_token_expires_at: Some(cached_token_expires_at),
    });
    let code = format!(
        "return {{ isCached: args.tok === '{CACHED_TOKEN}', isFresh: args.tok === '{FRESH_TOKEN}' }};"
    );
    store.upsert_workflow(WorkflowDefinition {
        id: "wf-oauth".to_string(),
        project_id: "proj-1".to_string(),
        name: "OAuth".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph {
            nodes: vec![
                node("t1", "manual", true, json!({})),
                node(
                    "call",
                    "javascript",
                    false,
                    json!({ "arguments": { "tok": "{{local.variables.tok}}" }, "code": code }),
                ),
            ],
            edges: vec![WorkflowEdge {
                source_node_id: "t1".to_string(),
                source_port_id: "success".to_string(),
                target_node_id: "call".to_string(),
            }],
        },
    });
    engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-oauth".to_string(),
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
        .await
}

/// What the step's code saw: the cached token, the fresh one, or no step.
fn token_seen(run: &WorkflowLogRecord) -> Option<(Value, Value)> {
    let step = run.step_trace.iter().find(|step| step.node_id == "call")?;
    let seen = &step.return_values["returnValue"];
    Some((
        seen["isCached"].clone().into(),
        seen["isFresh"].clone().into(),
    ))
}

#[tokio::test]
async fn a_fetched_token_is_logged_and_used() -> Result<(), Box<dyn std::error::Error>> {
    let valid_until = DateTime::parse_from_rfc3339("2030-01-02T03:04:05.006789Z")?;
    let provider = Provider(Ok(OAuth2TokenUpdate {
        access_token: FRESH_TOKEN.to_string(),
        expires_at: Some(valid_until.with_timezone(&Utc)),
        refreshed_at: Some(Utc::now()),
        did_refresh: true,
    }));
    let run = run(Utc::now() - ChronoDuration::minutes(5), provider).await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
    assert!(run.logs.contains(
        "Fetched a new OAuth 2.0 access token for {{local.variables.tok}}, valid until 2030-01-02T03:04:05.006Z."
    ));
    assert_eq!(token_seen(&run), Some((json!(false), json!(true))));
    assert!(!run.logs.contains(FRESH_TOKEN));
    Ok(())
}

#[tokio::test]
async fn a_cached_token_that_has_not_expired_is_used_when_a_refresh_fails(
) -> Result<(), Box<dyn std::error::Error>> {
    let expires_at = Utc::now() + ChronoDuration::seconds(30);
    let run = run(expires_at, Provider(Err(REFUSAL.to_string()))).await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
    let warning = format!(
        "Could not refresh the OAuth 2.0 access token for {{{{local.variables.tok}}}}: {REFUSAL} Using the cached token, which expires at {}.",
        expires_at.to_rfc3339_opts(SecondsFormat::Millis, true)
    );
    assert!(run.logs.contains(&warning), "{}", run.logs);
    assert_eq!(token_seen(&run), Some((json!(true), json!(false))));
    Ok(())
}

#[tokio::test]
async fn the_step_fails_when_no_token_will_do() -> Result<(), Box<dyn std::error::Error>> {
    let run = run(
        Utc::now() - ChronoDuration::minutes(5),
        Provider(Err(REFUSAL.to_string())),
    )
    .await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Error);
    let why = format!(
        "Could not get an OAuth 2.0 access token for {{{{local.variables.tok}}}}: {REFUSAL}"
    );
    // The step is in the run's trace as the one that failed, although it never started.
    let step = run.step_trace.last().ok_or("no step")?;
    assert_eq!(
        (step.node_id.as_str(), step.status.as_str()),
        ("call", "Error")
    );
    assert_eq!(step.error_message.as_deref(), Some(why.as_str()));
    assert_eq!(step.arguments, json!({}));
    assert_eq!(run.step_trace.run_error_message, None);
    assert!(run.logs.ends_with(&why), "{}", run.logs);
    Ok(())
}
