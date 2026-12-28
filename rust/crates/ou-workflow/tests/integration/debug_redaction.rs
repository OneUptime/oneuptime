//! Regression tests for `#13915`: formatting any secret-holding `ou-workflow`
//! struct with `{:?}` or `{:#?}` must never leak raw secrets, OAuth tokens,
//! webhook keys, or sensitive step arguments/outputs.

use chrono::Utc;
use ou_workflow::{
    ComponentRunOutcome, InMemoryWorkflowStore, IntegrationBackend, OAuth2TokenUpdate,
    RecordingIntegrationBackend, SensitiveValues, StorageMap, WorkflowDefinition, WorkflowGraph,
    WorkflowNode, WorkflowRunAs, WorkflowVariable, WorkflowVariableType, WorkspaceAuthRecord,
    WORKFLOW_LOG_REDACTED_VALUE,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

fn assert_redacted<T: std::fmt::Debug>(value: &T, secrets: &[&str]) {
    let compact = format!("{value:?}");
    let pretty = format!("{value:#?}");
    assert!(
        compact.contains(WORKFLOW_LOG_REDACTED_VALUE),
        "compact debug output should contain [REDACTED]: {compact}"
    );
    assert!(
        pretty.contains(WORKFLOW_LOG_REDACTED_VALUE),
        "pretty debug output should contain [REDACTED]: {pretty}"
    );
    for secret in secrets {
        assert!(
            !compact.contains(secret),
            "compact debug output leaked secret '{secret}': {compact}"
        );
        assert!(
            !pretty.contains(secret),
            "pretty debug output leaked secret '{secret}': {pretty}"
        );
    }
}

#[test]
fn workflow_variable_debug_redacts_secrets_and_oauth_tokens_but_keeps_plain_text() {
    let secret_var = WorkflowVariable {
        id: "var-secret-1".to_string(),
        project_id: "proj-1".to_string(),
        workflow_id: Some("wf-1".to_string()),
        name: "API_SECRET".to_string(),
        content: "super-secret-value-xyz-12345".to_string(),
        is_secret: true,
        variable_type: WorkflowVariableType::Text,
        oauth_access_token: Some("oauth-access-token-secret-999".to_string()),
        oauth_client_secret: Some("oauth-client-secret-888".to_string()),
        oauth_refresh_token: Some("oauth-refresh-token-777".to_string()),
        oauth_token_expires_at: Some(Utc::now()),
    };
    assert_redacted(
        &secret_var,
        &[
            "super-secret-value-xyz-12345",
            "oauth-access-token-secret-999",
            "oauth-client-secret-888",
            "oauth-refresh-token-777",
        ],
    );
    let compact = format!("{secret_var:?}");
    assert!(compact.contains("API_SECRET"));
    assert!(compact.contains("var-secret-1"));

    // OAuth2 variable always redacts `content` too, even when `is_secret` is false.
    let oauth_var = WorkflowVariable {
        id: "var-oauth-1".to_string(),
        project_id: "proj-1".to_string(),
        workflow_id: None,
        name: "OAUTH_CONN".to_string(),
        content: "oauth-content-blob-secret-456".to_string(),
        is_secret: false,
        variable_type: WorkflowVariableType::OAuth2,
        oauth_access_token: Some("ya29.live-access-token-secret".to_string()),
        oauth_client_secret: Some("GOCSPX-client-secret-secret".to_string()),
        oauth_refresh_token: Some("1//refresh-token-secret".to_string()),
        oauth_token_expires_at: None,
    };
    assert_redacted(
        &oauth_var,
        &[
            "oauth-content-blob-secret-456",
            "ya29.live-access-token-secret",
            "GOCSPX-client-secret-secret",
            "1//refresh-token-secret",
        ],
    );

    // Non-secret text variable still shows its non-sensitive content for debugging.
    let plain_var = WorkflowVariable {
        id: "var-plain-1".to_string(),
        project_id: "proj-1".to_string(),
        workflow_id: None,
        name: "ENVIRONMENT".to_string(),
        content: "production".to_string(),
        is_secret: false,
        variable_type: WorkflowVariableType::Text,
        oauth_access_token: None,
        oauth_client_secret: None,
        oauth_refresh_token: None,
        oauth_token_expires_at: None,
    };
    assert!(format!("{plain_var:?}").contains("production"));
}

#[test]
fn workflow_definition_and_nodes_redact_webhook_secrets_and_sensitive_arguments() {
    let mut node_args = Map::new();
    node_args.insert("title".to_string(), json!("Notify Ops"));
    node_args.insert(
        "request-headers".to_string(),
        json!({ "Authorization": "Bearer secret-header-token-111" }),
    );
    node_args.insert("smtp-password".to_string(), json!("smtp-pass-secret-222"));
    node_args.insert(
        "webhook-url".to_string(),
        json!("https://hooks.slack.com/services/T00/B00/secret-hook-333"),
    );
    node_args.insert(
        "nested".to_string(),
        json!({ "apiToken": "nested-api-token-444", "label": "visible-label" }),
    );

    let mut trigger_args = Map::new();
    trigger_args.insert(
        "signingSecret".to_string(),
        json!("trigger-signing-secret-555"),
    );
    trigger_args.insert("listen-on".to_string(), json!("incident"));

    let def = WorkflowDefinition {
        id: "wf-debug-1".to_string(),
        project_id: "proj-1".to_string(),
        name: "Alert Escalation".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("webhook".to_string()),
        trigger_arguments: trigger_args,
        webhook_secret_key: Some("wh-secret-key-666".to_string()),
        webhook_signing_secret: Some("wh-signing-secret-777".to_string()),
        incoming_email_secret_key: Some("email-secret-key-888".to_string()),
        run_as: WorkflowRunAs::default(),
        graph: WorkflowGraph {
            nodes: vec![WorkflowNode {
                id: "node-1".to_string(),
                component_id: "api-post".to_string(),
                is_trigger: false,
                arguments: node_args,
                title: Some("POST API".to_string()),
            }],
            edges: Vec::new(),
        },
    };

    assert_redacted(
        &def,
        &[
            "secret-header-token-111",
            "smtp-pass-secret-222",
            "secret-hook-333",
            "nested-api-token-444",
            "trigger-signing-secret-555",
            "wh-secret-key-666",
            "wh-signing-secret-777",
            "email-secret-key-888",
        ],
    );
    let compact = format!("{def:?}");
    assert!(compact.contains("Alert Escalation"));
    assert!(compact.contains("visible-label"));

    // Transitive redaction through `InMemoryWorkflowStore`.
    let store = InMemoryWorkflowStore::default();
    store.upsert_workflow(def);
    store.upsert_variable(WorkflowVariable {
        id: "v-store".to_string(),
        project_id: "proj-1".to_string(),
        workflow_id: None,
        name: "DB_PASS".to_string(),
        content: "db-password-secret-999".to_string(),
        is_secret: true,
        variable_type: WorkflowVariableType::Text,
        oauth_access_token: None,
        oauth_client_secret: None,
        oauth_refresh_token: None,
        oauth_token_expires_at: None,
    });
    assert_redacted(
        &store,
        &[
            "db-password-secret-999",
            "wh-secret-key-666",
            "wh-signing-secret-777",
            "email-secret-key-888",
            "smtp-pass-secret-222",
        ],
    );
}

#[tokio::test]
async fn runtime_template_oauth_sensitive_and_component_structs_redact_secrets() {
    let mut storage = StorageMap::default();
    storage.local_variables.insert(
        "API_KEY".to_string(),
        Value::String("storage-local-secret-111".to_string()),
    );
    storage.global_variables.insert(
        "GLOBAL_TOKEN".to_string(),
        Value::String("storage-global-secret-222".to_string()),
    );
    storage.components.insert(
        "step-1".to_string(),
        json!({ "body": "storage-component-secret-333" }).into(),
    );
    assert_redacted(
        &storage,
        &[
            "storage-local-secret-111",
            "storage-global-secret-222",
            "storage-component-secret-333",
        ],
    );

    let token_update = OAuth2TokenUpdate {
        access_token: "fresh-oauth-access-token-444".to_string(),
        expires_at: Some(Utc::now()),
        refreshed_at: Some(Utc::now()),
        did_refresh: true,
    };
    assert_redacted(&token_update, &["fresh-oauth-access-token-444"]);

    let mut sensitive = SensitiveValues::new();
    sensitive.carry_value(&"carried-upstream-secret-555".into());
    assert_redacted(&sensitive, &["carried-upstream-secret-555"]);

    let outcome =
        ComponentRunOutcome::ok("success", json!({ "token": "outcome-return-secret-666" }));
    assert_redacted(&outcome, &["outcome-return-secret-666"]);

    let backend = RecordingIntegrationBackend::default();
    backend.set_response("slack", json!({ "token": "canned-response-secret-777" }));
    let mut args = Map::new();
    args.insert("bot-token".to_string(), json!("recorded-call-secret-888"));
    let _ = backend.execute_integration("slack", "proj-1", &args).await;
    assert_redacted(
        &backend,
        &["canned-response-secret-777", "recorded-call-secret-888"],
    );

    let connection = WorkspaceAuthRecord {
        auth_token: "xoxb-saved-bot-token-999".to_string(),
        auth_token_expires_at: None,
        workspace_project_id: Some("T024BE7LD".to_string()),
        misc_data: Some(json!({ "appAccessToken": "teams-app-token-000" })),
    };
    assert_redacted(
        &connection,
        &["xoxb-saved-bot-token-999", "teams-app-token-000"],
    );

    // Ensure `BTreeMap` of redacted values stays safe too.
    let mut vars_map: BTreeMap<String, OAuth2TokenUpdate> = BTreeMap::new();
    vars_map.insert("k".to_string(), token_update);
    assert_redacted(&vars_map, &["fresh-oauth-access-token-444"]);
}
