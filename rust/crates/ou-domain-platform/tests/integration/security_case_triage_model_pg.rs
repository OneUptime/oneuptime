//! What OneUptime AI's triage of a security case asks its language model, over PostgreSQL with a
//! model that answers from a script.

use crate::security_case_triage_pg::ai_project;
use async_trait::async_trait;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::governance::{AIAgentRunLimits, AIRunLane, AIRunStopReason};
use ou_ai::run_limits::AiRunLimitsSource;
use ou_ai::service::{AiLogRequest, AiLogResponse, AiService, ProjectLlm};
use ou_ai::store::memory::{InMemoryAiStore, InMemoryProject};
use ou_ai::store::LlmProviderRecord;
use ou_ai::usage::AiUsage;
use ou_ai::{
    build_provider_request_body, LLMCompletionRequest, LLMCompletionResponse, LlmCompletionBackend,
    LlmError, LlmType, RequestAdaptation, StopReason,
};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::DbError;
use ou_domain_platform::testing::security_case_ai_project::{Answer, TestResult};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The address the cases are about.
const ADDRESS: &str = "203.0.113.9";

/// The time limit of a project whose runs may take a second, and its model, whose every answer
/// takes longer.
#[derive(Debug)]
struct Late(Arc<dyn ProjectLlm>);

#[async_trait]
impl AiRunLimitsSource for Late {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        AIAgentRunLimits {
            max_wall_clock_ms: 1_000,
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

#[async_trait]
impl ProjectLlm for Late {
    async fn assert_project_ai_enabled(&self, project_id: Uuid) -> Result<(), DbError> {
        self.0.assert_project_ai_enabled(project_id).await
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        self.0.execute_with_logging(request).await
    }
}

/// It uses no more tools then, and is asked for its report all the same (#18150).
#[tokio::test]
async fn a_triage_whose_time_is_up_still_writes_what_it_found() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let mut shop = ai_project(&pool).await?;
    let late = Arc::new(Late(Arc::clone(&shop.services.runs.project_llm)));
    shop.services.runs.run_limits = Arc::<Late>::clone(&late);
    shop.services.runs.project_llm = late;
    let case = shop.open_case("Failed sign-ins", "High", ADDRESS).await?;
    let report = format!(
        "**Summary**\nA brute force from {ADDRESS} that ended in a success [C1].\n\n**Assessment**\nLikely malicious [C1].\n\nVerdict: malicious\nPriority: critical\nPlaybook: none"
    );
    let looks_then_writes = [
        Answer::Calls("query_security_cases", json!({})),
        Answer::Writes(report),
    ];
    shop.triage(case, looks_then_writes).await?;

    let asked = shop.model.asked();
    assert!(asked[0].tools.is_some() && asked[1].tools.is_none());
    let triaged = shop.case(case).await?;
    assert_eq!(triaged["aiVerdict"], "Likely Malicious");
    let report = triaged["aiTriageReport"].as_str().unwrap_or_default();
    for said in ["A brute force from", "time limit of 1 minute"] {
        assert!(report.contains(said), "{report}");
    }
    Ok(())
}

/// An LLM provider that keeps what it is sent, and reads every case as benign.
#[derive(Debug, Default)]
struct KeepingProvider(Mutex<Vec<LLMCompletionRequest>>);

#[async_trait]
impl LlmCompletionBackend for KeepingProvider {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.0.lock().push(request.clone());
        Ok(LLMCompletionResponse {
            content: "**Summary**\nThe team's own scanner.\n\n**Assessment**\nLikely benign.\n\nVerdict: benign\nPriority: low\nPlaybook: none".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: None,
            model_name: None,
            reasoning: None,
        })
    }
}

/// As its Test and Ask AI are (#18803).
#[tokio::test]
async fn a_triage_is_sent_with_every_setting_of_the_projects_provider() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let mut shop = ai_project(&pool).await?;
    let settings = json!({
        "temperature": 0.9,
        "chat_template_kwargs": {"enable_thinking": false},
        "route": "eu-west"
    });
    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(shop.id, InMemoryProject::default());
    store.put_provider(LlmProviderRecord {
        id: shop.named("LlmProvider", "Scripted").await?,
        project_id: Some(shop.id),
        llm_type: Some("OpenAI".to_string()),
        model_name: Some("gpt-test".to_string()),
        additional_params: Some(settings.clone()),
        is_default: true,
        ..LlmProviderRecord::default()
    });
    let provider = Arc::new(KeepingProvider::default());
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    shop.services.runs.project_llm = Arc::new(AiService::new(
        store.clone(),
        store.clone(),
        store,
        usage,
        billing,
        provider.clone(),
    ));
    let case = shop.open_case("Failed sign-ins", "High", ADDRESS).await?;
    shop.work(case, "Investigation").await?;
    assert_eq!(shop.case(case).await?["aiVerdict"], "Likely Benign");

    let sent = provider.0.lock().clone();
    assert!(!sent.is_empty());
    for request in &sent {
        let body = build_provider_request_body(
            request,
            "gpt-test",
            &RequestAdaptation::for_model(LlmType::OpenAI, "gpt-test"),
        );
        for (name, value) in settings.as_object().into_iter().flatten() {
            assert_eq!(body.get(name), Some(value), "{name} of {body}");
        }
    }
    Ok(())
}
