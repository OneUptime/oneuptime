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
    client: Arc<LLMClient>,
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
        let client = Arc::new(
            LLMClient::new()
                .with_dns(Arc::new(dns))
                .with_extra_allowlist(vec![AllowlistEntry::ExactHost(FAKE_HOST.to_string())]),
        );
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

#[test]
fn endpoint_urls_are_worked_out_as_node_works_them_out() -> TestResult {
    let url = |llm_type: LlmType, base: Option<&str>| {
        let mut provider = config(llm_type);
        provider.base_url = base.map(ToString::to_string);
        LLMClient::resolve_endpoint_url(&provider)
    };

    // The OpenAI wire (LLMService.buildOpenAICompatibleUrl): a default for
    // the hosted providers, a path trusted, a bare server root given /v1,
    // the full endpoint used as it is, the query and fragment put back
    // after the path, the scheme in lower case.
    assert_eq!(
        url(LlmType::OpenAI, None)?,
        "https://api.openai.com/v1/chat/completions"
    );
    assert_eq!(
        url(LlmType::Groq, None)?,
        "https://api.groq.com/openai/v1/chat/completions"
    );
    assert_eq!(
        url(LlmType::Mistral, None)?,
        "https://api.mistral.ai/v1/chat/completions"
    );
    let compatible = |base: &str| url(LlmType::OpenAICompatible, Some(base));
    assert_eq!(
        compatible("http://vllm:8000")?,
        "http://vllm:8000/v1/chat/completions"
    );
    assert_eq!(
        compatible("http://vllm:8000/")?,
        "http://vllm:8000/v1/chat/completions"
    );
    assert_eq!(
        compatible("http://gw/openai/v1//")?,
        "http://gw/openai/v1/chat/completions"
    );
    assert_eq!(
        compatible("http://gw/v1/Chat/Completions")?,
        "http://gw/v1/Chat/Completions"
    );
    assert_eq!(
        compatible("HTTP://gw:8000/v1?key=a#frag")?,
        "http://gw:8000/v1/chat/completions?key=a#frag"
    );
    assert_eq!(
        compatible("  https://gw?x=1  ")?,
        "https://gw/v1/chat/completions?x=1"
    );
    assert_eq!(compatible("gw:8000/v1")?, "gw:8000/v1/v1/chat/completions");
    assert_eq!(compatible("http:///v1")?, "http:///v1/v1/chat/completions");

    // Azure OpenAI (LlmProviderEndpoint.resolveAzureOpenAI): the resource's
    // v1 API by default, a deployment URL given the default api-version
    // unless it names one.
    let azure = |base: &str| url(LlmType::AzureOpenAI, Some(base));
    assert_eq!(
        azure("https://res.openai.azure.com")?,
        "https://res.openai.azure.com/openai/v1/chat/completions"
    );
    assert_eq!(
        azure("https://res.openai.azure.com/OpenAI/")?,
        "https://res.openai.azure.com/OpenAI/v1/chat/completions"
    );
    assert_eq!(
        azure("https://res.openai.azure.com/openai/v1/chat/completions?trace=on")?,
        "https://res.openai.azure.com/openai/v1/chat/completions?trace=on"
    );
    assert_eq!(
        azure("https://res.openai.azure.com/openai/deployments/gpt-4o")?,
        "https://res.openai.azure.com/openai/deployments/gpt-4o/chat/completions?api-version=2024-10-21"
    );
    assert_eq!(
        azure("https://res.openai.azure.com/openai/deployments/gpt-4o/chat/completions/?api-version=2025-01-01-preview&x=a+b")?,
        "https://res.openai.azure.com/openai/deployments/gpt-4o/chat/completions?api-version=2025-01-01-preview&x=a+b"
    );
    // The port's own override stands in for Node's default api-version.
    let mut pinned = config(LlmType::AzureOpenAI);
    pinned.base_url = Some("https://res.openai.azure.com/openai/deployments/gpt-4o?".to_string());
    pinned.azure_api_version = Some("2024-06-01".to_string());
    assert_eq!(
        LLMClient::resolve_endpoint_url(&pinned)?,
        "https://res.openai.azure.com/openai/deployments/gpt-4o/chat/completions?api-version=2024-06-01"
    );

    // Anthropic (LlmProviderEndpoint.resolveAnthropicMessagesUrl): the API
    // by default, Claude in Microsoft Foundry at a resource's /anthropic,
    // and /messages after any other path.
    let anthropic = |base: Option<&str>| url(LlmType::Anthropic, base);
    assert_eq!(anthropic(None)?, "https://api.anthropic.com/v1/messages");
    assert_eq!(
        anthropic(Some("https://gw.example.com"))?,
        "https://gw.example.com/messages"
    );
    assert_eq!(
        anthropic(Some("https://gw.example.com/v1/"))?,
        "https://gw.example.com/v1/messages"
    );
    assert_eq!(
        anthropic(Some("https://gw.example.com/anthropic"))?,
        "https://gw.example.com/anthropic/v1/messages"
    );
    assert_eq!(
        anthropic(Some("https://contoso.services.ai.azure.com"))?,
        "https://contoso.services.ai.azure.com/anthropic/v1/messages"
    );
    assert_eq!(
        anthropic(Some("HTTPS://user:pw@Contoso.Services.AI.Azure.US:443/#x"))?,
        "https://user:pw@Contoso.Services.AI.Azure.US:443/anthropic/v1/messages"
    );
    assert_eq!(
        anthropic(Some(
            "https://contoso.services.ai.azure.cn/anthropic/v1/Messages?beta=1"
        ))?,
        "https://contoso.services.ai.azure.cn/anthropic/v1/Messages?beta=1"
    );
    assert_eq!(anthropic(Some("/proxy/v1"))?, "/proxy/v1/messages");

    // Ollama: /api/chat after the Base URL. (Node appends it to the URL as
    // typed; the port does not double a trailing slash or the path itself,
    // which Ollama does not serve.)
    let ollama = |base: &str| url(LlmType::Ollama, Some(base));
    assert_eq!(
        ollama("http://ollama:11434")?,
        "http://ollama:11434/api/chat"
    );
    assert_eq!(
        ollama("http://ollama:11434/")?,
        "http://ollama:11434/api/chat"
    );
    assert_eq!(
        ollama("http://ollama:11434/api/chat")?,
        "http://ollama:11434/api/chat"
    );
    Ok(())
}

#[test]
fn a_requests_own_timeout_wins_as_it_is_and_a_provider_timeout_is_clamped() {
    use std::time::Duration;
    // LLMService.buildRequestPolicy: request.requestTimeoutInMs, else the
    // provider's timeout (getProviderTimeoutInMs: none when <= 0, else
    // 10s..=3600s), else the default (Ollama 300s, the rest 120s).
    let mut provider = config(LlmType::OpenAI);
    assert_eq!(provider.effective_timeout(None), Duration::from_secs(120));
    assert_eq!(
        config(LlmType::Ollama).effective_timeout(None),
        Duration::from_secs(300)
    );
    for (seconds, expected) in [(0, 120), (5, 10), (30, 30), (7_200, 3_600)] {
        provider.request_timeout_in_seconds = Some(seconds);
        assert_eq!(
            provider.effective_timeout(None),
            Duration::from_secs(expected),
            "{seconds}"
        );
    }
    assert_eq!(
        provider.effective_timeout(Some(5_000)),
        Duration::from_millis(5_000)
    );
    assert_eq!(
        provider.effective_timeout(Some(7_200_000)),
        Duration::from_millis(7_200_000)
    );
}

#[tokio::test]
async fn a_completion_goes_to_the_provider_and_its_answer_comes_back() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply_json(
        StatusCode::OK,
        &json!({"model": "served", "choices": [{"message": {"content": "The deploy."}}]}),
    );
    let mut provider = config(LlmType::Mistral);
    provider.base_url = Some(fake.base("/v1"));
    provider.api_key = Some("mst".to_string());
    provider.model_name = Some("mistral-small".to_string());
    let answer = fake
        .client
        .complete(&request(provider, vec![LLMMessage::user("Why?")]))
        .await?;
    assert_eq!(answer.content, "The deploy.");
    assert_eq!(answer.model_name.as_deref(), Some("mistral-small"));

    let sent = fake.sent();
    assert_eq!(sent[0].path_and_query, "/v1/chat/completions");
    assert_eq!(sent[0].body["model"], "mistral-small");
    assert_eq!(
        sent[0].body["messages"],
        json!([{"role": "user", "content": "Why?"}])
    );
    Ok(())
}

#[tokio::test]
async fn a_provider_error_comes_back_as_bad_data_in_node_words() -> TestResult {
    let fake = Fake::start().await?;
    let mut provider = config(LlmType::Ollama);
    provider.base_url = Some(fake.base(""));
    fake.reply_text(StatusCode::SERVICE_UNAVAILABLE, "model is loading");
    let failed = fake
        .client
        .complete(&request(provider.clone(), vec![LLMMessage::user("hi")]))
        .await;
    match failed {
        Err(LlmError::ProviderHttp { status, message }) => {
            assert_eq!(status, 503);
            assert_eq!(message, r#"Ollama API error: {"data":"model is loading"}"#);
        }
        other => return Err(format!("expected a provider error, got {other:?}").into()),
    }

    // A body with a bad byte is read with U+FFFD in its place.
    let mut body = br#"{"message":{"content":"caf"#.to_vec();
    body.push(0xff);
    body.extend_from_slice(br#""}}"#);
    fake.reply_bytes(StatusCode::OK, body);
    let answer = fake
        .client
        .complete(&request(provider, vec![LLMMessage::user("hi")]))
        .await?;
    assert_eq!(answer.content, "caf\u{fffd}");
    Ok(())
}

#[tokio::test]
async fn a_400_naming_a_parameter_is_adapted_to_and_sent_again() -> TestResult {
    let fake = Fake::start().await?;
    let mut provider = config(LlmType::OpenAICompatible);
    provider.base_url = Some(fake.base("/v1"));
    provider.model_name = Some("adapt-model".to_string());
    let mut req = request(provider, vec![LLMMessage::user("hi")]);
    req.max_tokens = Some(10);
    fake.reply_json(
        StatusCode::BAD_REQUEST,
        &json!({"error": {"message": "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead."}}),
    );
    fake.reply_json(
        StatusCode::OK,
        &json!({"choices": [{"message": {"content": "ok"}}]}),
    );
    assert_eq!(fake.client.complete(&req).await?.content, "ok");
    let sent = fake.sent();
    assert_eq!(sent[0].body["max_tokens"], 10);
    assert_eq!(sent[1].body["max_completion_tokens"], 10);
    assert_eq!(sent[1].body.get("max_tokens"), None);

    // A 400 that names nothing to change is the answer.
    fake.reply_json(StatusCode::BAD_REQUEST, &json!({"error": "bad request"}));
    let failed = fake.client.complete(&req).await;
    assert!(
        matches!(failed, Err(LlmError::ProviderHttp { status: 400, .. })),
        "{failed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_endpoint_that_cannot_be_reached_or_used_is_refused() -> TestResult {
    // Nothing listens on a port that was just let go.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let fake = Fake::start().await?;
    let mut provider = config(LlmType::OpenAICompatible);
    provider.base_url = Some(format!("http://{FAKE_HOST}:{port}/v1"));
    let failed = fake
        .client
        .complete(&request(provider.clone(), vec![LLMMessage::user("hi")]))
        .await;
    assert!(matches!(failed, Err(LlmError::Transport(_))), "{failed:?}");

    provider.base_url = Some("http://exa mple.test/v1".to_string());
    let failed = fake
        .client
        .complete(&request(provider.clone(), vec![LLMMessage::user("hi")]))
        .await;
    assert!(invalid_config(failed).starts_with("malformed endpoint URL"));

    provider.base_url = Some("file:///v1".to_string());
    let failed = fake
        .client
        .complete(&request(provider.clone(), vec![LLMMessage::user("hi")]))
        .await;
    assert_eq!(invalid_config(failed), "endpoint URL missing host");

    // A key that cannot be sent as a header.
    provider.base_url = Some(fake.base("/v1"));
    provider.api_key = Some("sk-\u{1}x".to_string());
    let failed = fake
        .client
        .complete(&request(provider, vec![LLMMessage::user("hi")]))
        .await;
    assert_eq!(invalid_config(failed), "invalid API key header value");

    // The default client is the plain one.
    let failed = LLMClient::default()
        .complete(&request(
            config(LlmType::OpenAI),
            vec![LLMMessage::user("hi")],
        ))
        .await;
    assert_eq!(invalid_config(failed), "OpenAI API key is required");
    Ok(())
}

#[tokio::test]
async fn the_system_resolver_reads_ip_literals_and_names() -> TestResult {
    let dns = SystemDnsLookup;
    let literal = dns.resolve("10.1.2.3", 80).await?;
    assert_eq!(literal, vec![IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3))]);
    let localhost = dns.resolve("localhost", 80).await?;
    assert!(localhost.iter().all(IpAddr::is_loopback) && !localhost.is_empty());
    let failed = dns.resolve("bad\0host", 80).await;
    assert!(matches!(failed, Err(LlmError::Transport(_))), "{failed:?}");
    Ok(())
}

#[test]
fn a_request_shows_provider_errors_unless_told_not_to() -> TestResult {
    // Node: includeProviderErrorDetails !== false.
    let read: LLMCompletionRequest = serde_json::from_value(json!({
        "messages": [],
        "llmProviderConfig": {"llmType": "OpenAI", "isGlobalProvider": false}
    }))?;
    assert!(read.include_provider_error_details);
    Ok(())
}

#[test]
fn an_error_naming_a_parameter_teaches_the_adaptation() {
    let learn = |adaptation: &mut RequestAdaptation, error: &str| {
        adaptation.learn_from_400(LlmType::OpenAI, error)
    };

    // vLLM refuses max_completion_tokens as an extra field.
    let mut adaptation = RequestAdaptation {
        token_limit_param: TokenLimitParam::MaxCompletionTokens,
        ..RequestAdaptation::default()
    };
    assert!(learn(
        &mut adaptation,
        r#"{"type":"extra_forbidden","loc":["body","max_completion_tokens"]}"#
    ));
    assert_eq!(adaptation.token_limit_param, TokenLimitParam::MaxTokens);

    for error in [
        "top_p is not supported with this model",
        "Unrecognized request argument supplied: top_p",
        "unknown field top_p",
        "This model does not support top_p",
        "Invalid value for top_p",
    ] {
        let mut adaptation = RequestAdaptation::default();
        assert!(learn(&mut adaptation, error), "{error}");
        assert!(adaptation.unsupported_params.contains("top_p"), "{error}");
        // The same error again teaches nothing new.
        assert!(!learn(&mut adaptation, error), "{error}");
    }
}

#[test]
fn internal_addresses_are_scrubbed_from_provider_words() {
    assert_eq!(
        scrub_internal_addresses("connect to [fd00::1]:8443 failed"),
        "connect to [redacted-address] failed"
    );
    assert_eq!(
        scrub_internal_addresses("POST http://[fd00::1]:8443/v1 and [fd00::2]"),
        "POST [redacted-address] and [redacted-address]"
    );
}

#[tokio::test]
async fn an_agentic_step_asks_its_provider_through_llm_client() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply_json(
        StatusCode::OK,
        &json!({"choices": [{"message": {"content": "{\"ok\": true}"}}]}),
    );
    let mut provider = config(LlmType::OpenAI);
    provider.base_url = Some(fake.base("/v1"));
    provider.api_key = Some("sk".to_string());
    let runner = AgenticStepRunner::new(
        Arc::clone(&fake.client) as Arc<dyn LlmCompletionBackend>,
        Arc::new(InMemoryObservabilityExecutor::with_defaults()),
    );
    let mut step = AgenticStepRunRequest::new(
        "p",
        "Workflow AI",
        vec![LLMMessage::user("Check.")],
        provider,
    );
    step.output_schema = Some(json!({"type": "object", "required": ["ok"]}));
    let result = runner.run(&step).await?;
    assert!(result.success, "{:?}", result.error_message);
    assert_eq!(result.structured_output, Some(json!({"ok": true})));
    // The schema went to the provider as Node's system turn.
    let sent = fake.sent();
    let turns = sent[0].body["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(turns.iter().any(|t| t["role"] == "system"
        && t["content"]
            .as_str()
            .is_some_and(|c| c.starts_with("# Structured Output Requirement"))));
    Ok(())
}
