//! What a run of AI steps says of a provider that did not answer it (#17045): the first line of
//! what the provider said, where that quotes nothing of the request, and never its key. The AI
//! Log of the call says the same.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use ou_ai::agentic::{AgenticStepRunRequest, AgenticStepRunner, UnavailableObservabilityExecutor};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::project_llm_backend::{ProjectLlmBackend, ProjectLlmCallContext};
use ou_ai::service::{AiService, LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS};
use ou_ai::store::memory::InMemoryProject;
use ou_ai::store::LlmProviderRecord;
use ou_ai::usage::AiUsage;
use ou_ai::{LLMClient, LLMMessage, StaticDnsLookup};
use ou_http_kit::AllowlistEntry;
use serde_json::json;
use tokio::net::TcpListener;

use crate::common::{provider, Stores, TestResult, PROJECT};

const HOST: &str = "llm.example.com";
const FEATURE: &str = "Runbook AI Step";

/// The port of a provider that answers every request with this, or of none at all.
async fn port_of_a_provider(
    answer: Option<(u16, String)>,
) -> Result<u16, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    if let Some((status, body)) = answer {
        let status = StatusCode::from_u16(status)?;
        let app = Router::new().fallback(move || {
            let body = body.clone();
            async move { (status, body) }
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
    }
    Ok(port)
}

/// A runner of the project's AI steps, its provider at `port`.
async fn runner_of(
    stores: &Stores,
    key: &str,
    port: u16,
) -> Result<AgenticStepRunner, Box<dyn std::error::Error>> {
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    stores
        .add_provider(&LlmProviderRecord {
            llm_type: Some("OpenAICompatible".to_string()),
            api_key: Some(key.to_string()),
            base_url: Some(format!("http://{HOST}:{port}/v1")),
            is_default: true,
            ..provider("Own model", Some(PROJECT))
        })
        .await?;
    let dns = Arc::new(StaticDnsLookup::new());
    dns.insert(HOST, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let client = LLMClient::new()
        .with_dns(dns)
        .with_extra_allowlist(vec![AllowlistEntry::parse(HOST).ok_or("no host name")?]);
    let service = AiService::new(
        Arc::clone(&stores.projects),
        Arc::clone(&stores.providers),
        Arc::clone(&stores.logs),
        AiUsage::new(
            Arc::clone(&stores.projects),
            Arc::clone(&stores.providers),
            Arc::clone(&stores.logs),
            AiDailyUsageCounter::without_valkey(),
            false,
        ),
        AiBilling::new(
            Arc::clone(&stores.projects),
            RechargeGuard::without_valkey(),
            false,
            None,
        ),
        Arc::new(client),
    );
    let calls = ProjectLlmCallContext::new(PROJECT, FEATURE);
    Ok(AgenticStepRunner::new(
        Arc::new(ProjectLlmBackend::new(Arc::new(service), calls)),
        Arc::new(UnavailableObservabilityExecutor),
    ))
}

#[tokio::test]
async fn a_failed_step_and_its_ai_log_say_what_the_provider_answered() -> TestResult {
    let key = ["a", "providers", "own", "key"].join("-");
    let says = |message: &str| {
        json!({ "error": { "message": message, "type": "requests", "code": null } }).to_string()
    };
    for (answer, said) in [
        // Words that do not tell what kind of failure it is: by the status behind them a run is
        // tried again for as long as an outage may last.
        (
            Some((429, says("slow down"))),
            "OpenAICompatible API error: slow down (HTTP 429 Too Many Requests)",
        ),
        (
            Some((500, says("model is on fire"))),
            "OpenAICompatible API error: model is on fire (HTTP 500 Internal Server Error)",
        ),
        (
            Some((401, says(&format!("Incorrect API key provided: {key}.")))),
            "OpenAICompatible API error: Incorrect API key provided: [REDACTED].",
        ),
        // A web page says nothing that could be shown: its status does.
        (
            Some((502, "<html><body>bad gateway</body></html>".to_string())),
            "The LLM provider answered HTTP 502 Bad Gateway. Review the provider under Project Settings → AI → LLM Providers, then try again.",
        ),
        (
            None,
            "OpenAICompatible API request failed: the LLM provider refused the connection.",
        ),
    ] {
        let stores = Stores::memory();
        let port = port_of_a_provider(answer).await?;
        let runner = runner_of(&stores, &key, port).await?;
        let mut step = AgenticStepRunRequest::new(
            PROJECT.to_string(),
            FEATURE,
            vec![LLMMessage::user("What now?")],
            ProjectLlmBackend::request_provider_config(),
        );
        step.request_retries = Some(0);
        // A caller that wants none of the provider's words kept is given none.
        for (keeps_words, said) in [(true, said), (false, LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS)] {
            step.store_error_details = keeps_words;
            let failed = runner.run(&step).await;
            let error = failed.err().ok_or("the provider answered")?;
            assert_eq!(error.to_string(), said);
            let logs = stores.logs_of(PROJECT).await?;
            let log = logs.last().ok_or("no AI Log")?;
            assert_eq!(log.status_message.as_deref(), Some(said));
        }
    }
    Ok(())
}
