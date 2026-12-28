use std::sync::Arc;

use crate::agentic::{LlmCompletionBackend, ObservabilityToolExecutor, ToolExecutionOutcome};
use crate::ask_ai::routes::NEEDS_AI_SERVICE;
use crate::auto_remediation::pull_request_notes::PullRequestOpened;
use crate::code_webhooks::ProductNameSource;
use crate::governance::AI_DISABLED_MESSAGE;
use crate::llm::{LLMClient, LLMProviderConfig, LlmType};
use crate::pipelines::domain::{
    opt_str, AiState, ClosedLoopEventNotification, ClosedLoopEventPublisher,
};
use crate::pipelines::StandInProjectLlm;
use crate::store::{AiPipelineStore, InMemoryAiPipelinesStore};
use crate::telemetry_read_scope::{TelemetryReadScopes, TelemetryScope};
use async_trait::async_trait;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_db_pg::enterprise_features::CommunityEditionFeatures;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::InteractionProps;
use ou_security::{ClientIpResolver, WrongComponentKeyLimit};
use ou_security_connectors::ConnectorTransport;
use serde_json::{json, Map, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubBrandName;

#[async_trait]
impl ProductNameSource for StubBrandName {
    async fn product_name(&self) -> Option<String> {
        Some("Acme Brand".to_string())
    }
}

#[derive(Debug)]
struct StubTelemetryScopes;

#[async_trait]
impl TelemetryReadScopes for StubTelemetryScopes {
    async fn read_scope(
        &self,
        _props: &InteractionProps,
        _table: &str,
    ) -> Result<TelemetryScope, String> {
        Ok(TelemetryScope::project_wide())
    }
}

#[derive(Debug)]
struct StubPublisher;

#[async_trait]
impl ClosedLoopEventPublisher for StubPublisher {
    async fn publish(&self, _event: ClosedLoopEventNotification) {}
}

#[derive(Debug)]
struct StubPrOpened;

#[async_trait]
impl PullRequestOpened for StubPrOpened {
    async fn opened(
        &self,
        _project_id: &str,
        _run_id: &str,
        _pull_request_url: &str,
        _title: &str,
    ) {
    }
}

#[derive(Debug)]
struct StubObsExecutor;

#[async_trait]
impl ObservabilityToolExecutor for StubObsExecutor {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        _tool_name: &str,
        _arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        Ok(ToolExecutionOutcome {
            success: true,
            text: "{}".to_string(),
            row_count: Some(0),
            error_message: None,
            details: None,
        })
    }
}

#[test]
fn a_field_is_read_trimmed_and_only_where_it_is_text() {
    let mut map = Map::new();
    map.insert("a".to_string(), json!("  hi  "));
    map.insert("b".to_string(), json!("   "));
    map.insert("c".to_string(), json!(42));
    assert_eq!(opt_str(&map, "a"), Some("hi"));
    assert_eq!(opt_str(&map, "b"), None);
    assert_eq!(opt_str(&map, "c"), None);
    assert_eq!(opt_str(&map, "missing"), None);
}

#[tokio::test]
async fn a_state_holds_what_it_is_built_with_and_asks_whether_a_projects_ai_is_on() -> TestResult {
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();

    let default_provider = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };

    let scopes: Arc<dyn TelemetryReadScopes> = Arc::new(StubTelemetryScopes);
    let trial_gate: Arc<dyn TrialFeatureGate> = Arc::new(NothingHeldBack);
    let connector_transport: Arc<dyn ConnectorTransport> =
        crate::llm_connections::guarded_transport(false, "1.0.0");
    let models: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
    let store: Arc<dyn AiPipelineStore> = Arc::new(InMemoryAiPipelinesStore::new());
    let state = AiState::with_pipeline_store(Arc::clone(&models), Arc::clone(&store))
        .with_telemetry_read_scopes(scopes)
        .with_remediation_round_counters(Arc::new(LocalCacheBackend::new(32)))
        .with_wrong_component_keys(
            Arc::new(WrongComponentKeyLimit::in_memory()),
            ClientIpResolver::default(),
        )
        .with_trial_gate(trial_gate)
        .with_llm_connector_transport(connector_transport)
        .with_observability_executor(Arc::new(StubObsExecutor))
        .with_dashboard_url("https://oneuptime.example/dashboard")
        .with_plan_limits(crate::setup_actions::plan_limits::PlanLimits::default())
        .with_closed_loop_publisher(Arc::new(StubPublisher))
        .with_run_feed(OnCallRunFeedRelay::default())
        .with_pull_request_opened(Arc::new(StubPrOpened))
        .with_connection_tokens_kept_off_global_runners(true)
        .with_product_name(Arc::new(StubBrandName))
        .with_enterprise_features(Arc::new(CommunityEditionFeatures))
        .with_remediation_locks(Semaphore::in_process());

    assert!(state.telemetry_read_scopes().is_some());
    assert!(state.counts_wrong_agent_keys_together());
    assert!(state.llm_connector_transport().is_some());
    assert!(state.external_mcp_access().is_none());
    assert!(state.project_llm_service().is_none());
    assert!(!state.is_billing_enabled());
    assert!(state.run_limits_source().is_none());
    assert!(state.action_deps().is_none());
    assert!(!state.reads_telemetry());
    assert!(state.pull_request_opened().is_some());
    assert!(state.suggested_fixes().is_none());
    assert!(state.server_products().is_none());

    // Without the AI service no work starts.
    let refused = state
        .assert_ai_enabled(&project_str)
        .await
        .err()
        .ok_or("work started without the AI service")?;
    assert_eq!(refused.to_string(), NEEDS_AI_SERVICE);

    // With it, a project whose AI is on goes on.
    let without_ai = Uuid::new_v4();
    let ai =
        StandInProjectLlm::new(default_provider, Arc::clone(&models)).without_ai_in(without_ai);
    let state = AiState::with_pipeline_store(models, store).with_project_llm(Arc::new(ai));
    assert!(state.project_llm_service().is_some());
    state.assert_ai_enabled(&project_str).await?;
    for (project, said) in [
        (without_ai.to_string(), AI_DISABLED_MESSAGE),
        ("not-a-uuid".to_string(), "Invalid projectId"),
    ] {
        let refused = state
            .assert_ai_enabled(&project)
            .await
            .err()
            .ok_or("a project without AI went on")?;
        assert_eq!(refused.to_string(), said, "{project}");
    }
    Ok(())
}
