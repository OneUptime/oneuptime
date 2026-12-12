//! `LLMClient` against fake providers on 127.0.0.1, compared with Node's
//! LLMService (packages/Common/Server/Utils/LLM/LLMService.ts) and
//! LlmProviderEndpoint (packages/Common/Utils/LLM/LlmProviderEndpoint.ts).

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_ai::*;
use ou_http_kit::AllowlistEntry;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FAKE_HOST: &str = "mock-llm.test";

/// A request the fake provider was sent.
#[derive(Debug, Clone)]
struct Sent {
    path_and_query: String,
    headers: HeaderMap,
    body: Value,
}

/// A reply the fake provider gives: status, content type and body.
type Reply = (StatusCode, &'static str, Vec<u8>);

#[derive(Default)]
struct FakeProvider {
    sent: Mutex<Vec<Sent>>,
    replies: Mutex<VecDeque<Reply>>,
}

async fn answer(State(fake): State<Arc<FakeProvider>>, request: Request) -> Response {
    let path_and_query = request
        .uri()
        .path_and_query()
        .map(ToString::to_string)
        .unwrap_or_default();
    let headers = request.headers().clone();
    let bytes = request
        .into_body()
        .collect()
        .await
        .map(|collected| collected.to_bytes())
        .unwrap_or_default();
    fake.sent.lock().push(Sent {
        path_and_query,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    });
    let (status, content_type, body) = fake.replies.lock().pop_front().unwrap_or((
        StatusCode::INTERNAL_SERVER_ERROR,
        "text/plain",
        b"no reply scripted".to_vec(),
    ));
    (status, [("content-type", content_type)], Body::from(body)).into_response()
}

/// A provider on 127.0.0.1 that records what it is sent and answers with
/// the replies scripted for it, in order.
struct Fake {
    port: u16,
    provider: Arc<FakeProvider>,
    client: LLMClient,
}

impl Fake {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let provider = Arc::new(FakeProvider::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&provider));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let dns = StaticDnsLookup::new();
        dns.insert(FAKE_HOST, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        let client = LLMClient::new()
            .with_dns(Arc::new(dns))
            .with_extra_allowlist(vec![AllowlistEntry::ExactHost(FAKE_HOST.to_string())]);
        Ok(Self {
            port,
            provider,
            client,
        })
    }

    fn base(&self, path: &str) -> String {
        format!("http://{FAKE_HOST}:{}{path}", self.port)
    }

    fn reply_json(&self, status: StatusCode, body: &Value) {
        self.provider.replies.lock().push_back((
            status,
            "application/json",
            body.to_string().into_bytes(),
        ));
    }

    fn reply_text(&self, status: StatusCode, body: &str) {
        self.provider
            .replies
            .lock()
            .push_back((status, "text/plain", body.as_bytes().to_vec()));
    }

    fn reply_bytes(&self, status: StatusCode, body: Vec<u8>) {
        self.provider
            .replies
            .lock()
            .push_back((status, "application/octet-stream", body));
    }

    fn sent(&self) -> Vec<Sent> {
        self.provider.sent.lock().clone()
    }
}

fn request(provider: LLMProviderConfig, messages: Vec<LLMMessage>) -> LLMCompletionRequest {
    LLMCompletionRequest {
        messages,
        temperature: None,
        max_tokens: None,
        additional_params: None,
        tools: None,
        request_timeout_in_ms: None,
        request_retries: Some(0),
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
        llm_provider_config: provider,
    }
}

fn invalid_config(result: Result<LLMCompletionResponse, LlmError>) -> String {
    match result {
        Err(LlmError::InvalidConfig(message)) => message,
        other => format!("not an InvalidConfig error: {other:?}"),
    }
}

const ALL_TYPES: [LlmType; 7] = [
    LlmType::OpenAI,
    LlmType::AzureOpenAI,
    LlmType::Anthropic,
    LlmType::Groq,
    LlmType::Mistral,
    LlmType::Ollama,
    LlmType::OpenAICompatible,
];

fn config(llm_type: LlmType) -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type,
        api_key: None,
        base_url: None,
        model_name: None,
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

#[test]
fn a_provider_without_a_model_name_asks_for_nodes_default_model() {
    // LLMService: defaultModels (OpenAI, Groq, Mistral),
    // AZURE_OPENAI_DEFAULT_DEPLOYMENT, ANTHROPIC_DEFAULT_MODEL and Ollama's
    // "llama3.1".
    let expected = [
        (LlmType::OpenAI, "gpt-5.1"),
        (LlmType::AzureOpenAI, "gpt-4o"),
        (LlmType::Anthropic, "claude-sonnet-5-5"),
        (LlmType::Groq, "llama-3.3-70b-versatile"),
        (LlmType::Mistral, "mistral-large-latest"),
        (LlmType::Ollama, "llama3.1"),
    ];
    for (llm_type, model) in expected {
        assert_eq!(llm_type.default_model(), model, "{llm_type:?}");
        assert_eq!(config(llm_type).effective_model(), model, "{llm_type:?}");
    }
}

#[tokio::test]
async fn provider_settings_are_checked_as_node_checks_them() -> TestResult {
    let client = LLMClient::new();
    let ask = |provider: LLMProviderConfig| request(provider, vec![LLMMessage::user("hi")]);

    // The key first, in Node's words; a key of white space is no key.
    for (llm_type, message) in [
        (LlmType::OpenAI, "OpenAI API key is required"),
        (LlmType::Groq, "Groq API key is required"),
        (LlmType::Mistral, "Mistral API key is required"),
        (LlmType::Anthropic, "Anthropic API key is required"),
        (
            LlmType::AzureOpenAI,
            "Azure OpenAI API key is required: KEY 1 or KEY 2 from the resource's Keys and Endpoint page in the Azure portal.",
        ),
    ] {
        let mut provider = config(llm_type);
        provider.api_key = Some("  ".to_string());
        assert_eq!(invalid_config(client.complete(&ask(provider)).await), message);
    }

    // Then the Base URL, for the providers that have no default one.
    let mut azure = config(LlmType::AzureOpenAI);
    azure.api_key = Some("key".to_string());
    assert_eq!(
        invalid_config(client.complete(&ask(azure)).await),
        "Azure OpenAI Base URL is required: your Microsoft Foundry or Azure OpenAI resource's endpoint (e.g. https://<resource>.openai.azure.com/openai/v1)."
    );
    assert_eq!(
        invalid_config(client.complete(&ask(config(LlmType::OpenAICompatible))).await),
        "Base URL is required for OpenAI-compatible providers (e.g. http://your-vllm-server:8000/v1)"
    );
    let mut ollama = config(LlmType::Ollama);
    ollama.base_url = Some(String::new());
    assert_eq!(
        invalid_config(client.complete(&ask(ollama)).await),
        "Ollama base URL is required"
    );
    assert_eq!(LlmType::Ollama.default_base_url(), None);
    Ok(())
}

#[tokio::test]
async fn ollama_is_sent_no_key_and_an_openai_compatible_server_its_key() -> TestResult {
    let fake = Fake::start().await?;
    let reply = json!({"model": "llama3.1", "message": {"role": "assistant", "content": "ok"}});
    fake.reply_json(StatusCode::OK, &reply);
    let mut ollama = config(LlmType::Ollama);
    ollama.base_url = Some(fake.base(""));
    ollama.api_key = Some("ollama-key".to_string());
    fake.client
        .complete(&request(ollama, vec![LLMMessage::user("hi")]))
        .await?;

    fake.reply_json(
        StatusCode::OK,
        &json!({"choices": [{"message": {"content": "ok"}}]}),
    );
    let mut compatible = config(LlmType::OpenAICompatible);
    compatible.base_url = Some(fake.base("/v1"));
    compatible.api_key = Some(" vllm-key ".to_string());
    fake.client
        .complete(&request(compatible, vec![LLMMessage::user("hi")]))
        .await?;

    let sent = fake.sent();
    // Node's Ollama branch sends Content-Type only: Ollama is keyless.
    assert_eq!(sent[0].headers.get("authorization"), None);
    assert_eq!(
        sent[1].headers.get("authorization").map(|v| v.as_bytes()),
        Some(&b"Bearer vllm-key"[..])
    );
    Ok(())
}
