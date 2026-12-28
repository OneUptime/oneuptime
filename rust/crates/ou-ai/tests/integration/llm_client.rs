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
/// The names of the resource in the guide "Microsoft Foundry and Azure OpenAI": the fake
/// provider answers for them too.
const FOUNDRY_HOSTS: [&str; 2] = [
    "contoso-ai.openai.azure.com",
    "contoso-ai.services.ai.azure.com",
];
/// The guide itself.
const FOUNDRY_GUIDE: &str =
    include_str!("../../../../../packages/App/FeatureSet/Docs/Content/en/ai/microsoft-foundry.md");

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
        let mut allowlist = Vec::new();
        for host in [FAKE_HOST].into_iter().chain(FOUNDRY_HOSTS) {
            dns.insert(host, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
            allowlist.push(AllowlistEntry::ExactHost(host.to_string()));
        }
        let client = Arc::new(
            LLMClient::new()
                .with_dns(Arc::new(dns))
                .with_extra_allowlist(allowlist),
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

    // A blank Model Name: the server's list is asked first, with the same key.
    fake.reply_json(StatusCode::OK, &json!({"data": [{"id": "served"}]}));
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
    for asked in &sent[1..] {
        assert_eq!(
            asked.headers.get("authorization").map(|v| v.as_bytes()),
            Some(&b"Bearer vllm-key"[..])
        );
    }
    assert_eq!(sent[1].path_and_query, "/v1/models");
    assert_eq!(sent[2].body["model"], json!("served"));
    Ok(())
}

/// An OpenAI-compatible provider whose Model Name is blank uses the first model its server lists
/// (`LLMService.getOpenAICompatibleServedModel`): asked once for a few minutes, and again at once
/// after a request to it failed.
#[tokio::test]
async fn an_openai_compatible_server_is_asked_which_model_it_serves() -> TestResult {
    let fake = Fake::start().await?;
    let mut compatible = config(LlmType::OpenAICompatible);
    compatible.base_url = Some(fake.base("/v1"));
    let ask = request(compatible.clone(), vec![LLMMessage::user("hi")]);
    let ok = json!({"choices": [{"message": {"content": "ok"}}]});

    fake.reply_json(
        StatusCode::OK,
        &json!({"object": "list", "data": [{"id": "llama-3-8b"}, {"id": "qwen-2"}]}),
    );
    fake.reply_json(StatusCode::OK, &ok);
    let answer = fake.client.complete(&ask).await?;
    assert_eq!(answer.model_name.as_deref(), Some("llama-3-8b"));

    // Remembered: the next request is not preceded by the list.
    fake.reply_json(StatusCode::OK, &ok);
    fake.client.complete(&ask).await?;

    // A request to it fails: the next one asks the server again.
    fake.reply_json(
        StatusCode::NOT_FOUND,
        &json!({"error": {"message": "The model `llama-3-8b` does not exist."}}),
    );
    let failed = fake.client.complete(&ask).await;
    assert!(
        matches!(failed, Err(LlmError::ProviderHttp { status: 404, .. })),
        "{failed:?}"
    );
    fake.reply_json(StatusCode::OK, &json!({"data": [{"id": "qwen-2"}]}));
    fake.reply_json(StatusCode::OK, &ok);
    fake.client.complete(&ask).await?;

    // Another key is another list (a gateway lists each key's own models).
    let mut keyed = compatible;
    keyed.api_key = Some("gateway-key".to_string());
    fake.reply_json(StatusCode::OK, &json!({"data": [{"id": "gateway-model"}]}));
    fake.reply_json(StatusCode::OK, &ok);
    fake.client
        .complete(&request(keyed, vec![LLMMessage::user("hi")]))
        .await?;

    let asked: Vec<(String, Value)> = fake
        .sent()
        .into_iter()
        .map(|sent| (sent.path_and_query, sent.body["model"].clone()))
        .collect();
    assert_eq!(
        asked,
        [
            ("/v1/models".to_string(), Value::Null),
            ("/v1/chat/completions".to_string(), json!("llama-3-8b")),
            ("/v1/chat/completions".to_string(), json!("llama-3-8b")),
            ("/v1/chat/completions".to_string(), json!("llama-3-8b")),
            ("/v1/models".to_string(), Value::Null),
            ("/v1/chat/completions".to_string(), json!("qwen-2")),
            ("/v1/models".to_string(), Value::Null),
            ("/v1/chat/completions".to_string(), json!("gateway-model")),
        ]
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
        Err(LlmError::ProviderHttp {
            status,
            message,
            provider_message,
            ..
        }) => {
            assert_eq!(status, 503);
            assert_eq!(message, r#"Ollama API error: {"data":"model is loading"}"#);
            // What the provider said, in its own words, beside it.
            assert_eq!(provider_message, "model is loading");
        }
        other => return Err(format!("expected a provider error, got {other:?}").into()),
    }

    // Its words keep their lines, an internal address in them scrubbed.
    fake.reply_json(
        StatusCode::BAD_GATEWAY,
        &json!({"error": {"message": "upstream failed\nretry 10.42.0.15:11434 later"}}),
    );
    let failed = fake
        .client
        .complete(&request(provider.clone(), vec![LLMMessage::user("hi")]))
        .await;
    match failed {
        Err(LlmError::ProviderHttp {
            provider_message, ..
        }) => assert_eq!(
            provider_message,
            "upstream failed\nretry [redacted-address] later"
        ),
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
        &json!({"error": {
            "message": "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
            "type": "invalid_request_error",
            "param": "max_tokens",
            "code": "unsupported_parameter"
        }}),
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
fn internal_addresses_are_scrubbed_from_provider_words() {
    assert_eq!(
        scrub_internal_addresses("connect to [fd00::1]:8443 failed"),
        "connect to [redacted-address] failed"
    );
    assert_eq!(
        scrub_internal_addresses("POST http://[fd00::1]:8443/v1 and [fd00::2]"),
        "POST [redacted-address] and [redacted-address]"
    );
    // Next to a quote, a name or the end of a sentence, as clients, proxies and JSON write one.
    for (words, shown) in [
        (
            "HTTPConnectionPool(host='10.42.0.15', port=8000): Max retries exceeded",
            "HTTPConnectionPool(host='[redacted-address]', port=8000): Max retries exceeded",
        ),
        (
            r#"{"code":"ECONNREFUSED","address":"10.42.0.15","port":8000}"#,
            r#"{"code":"ECONNREFUSED","address":"[redacted-address]","port":8000}"#,
        ),
        (
            r#"{"error":"Post \"http://vllm.ai.svc.cluster.local/v1\": dial tcp 10.42.0.15:80: refused"}"#,
            r#"{"error":"Post \"[redacted-address]\": dial tcp [redacted-address]: refused"}"#,
        ),
        (
            r"tried:\n10.42.0.15, \u0027vllm.internal\u0027",
            r"tried:\n[redacted-address], \u0027[redacted-address]\u0027",
        ),
        (
            r"api_base=http:\/\/10.42.0.15:8000\/v1?key=a\u0026b=c, model=qwen",
            r"api_base=http:\/\[redacted-address], model=qwen",
        ),
        (
            "last error: ipv4:10.42.0.15:50051: refused (/10.42.0.16:8080).",
            "last error: [redacted-address]: refused ([redacted-address]).",
        ),
        (
            "host=fd00::1,port=8000 is not vllm.internal.",
            "host=[redacted-address],port=8000 is not [redacted-address].",
        ),
    ] {
        assert_eq!(scrub_internal_addresses(words), shown);
    }
    // The rest of a URL goes with its host, and what is no address stays as it is.
    assert_eq!(
        scrub_internal_addresses("GET http://10.42.0.15/v1(a)?key=b&c=d,e;f=g"),
        "GET [redacted-address]"
    );
    for words in [
        r#"File "/root/.local/lib/python3.12/app.py", line 12, std::io::Error"#,
        "https://api.example.com/v1?model=qwen2.5:7b, at 07:21:39.5",
    ] {
        assert_eq!(scrub_internal_addresses(words), words);
    }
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

/// A provider of type Azure OpenAI / Microsoft Foundry at `base_url`.
fn foundry(base_url: String, model_name: Option<&str>) -> LLMProviderConfig {
    LLMProviderConfig {
        api_key: Some("resource-key-1".to_string()),
        base_url: Some(base_url),
        model_name: model_name.map(str::to_string),
        ..config(LlmType::AzureOpenAI)
    }
}

/// What Claude answers "ping" with.
fn claude_says_pong() -> Value {
    json!({"content": [{"type": "text", "text": "pong"}], "stop_reason": "end_turn"})
}

#[test]
fn a_foundry_provider_speaks_anthropics_api_at_an_anthropic_address_only() {
    let api_at = |llm_type: LlmType, base_url: &str| {
        let mut provider = config(llm_type);
        provider.base_url = Some(base_url.to_string());
        provider.api_type()
    };
    for base_url in [
        "https://contoso.services.ai.azure.com/anthropic",
        "https://contoso.services.ai.azure.com/anthropic/",
        "https://contoso.services.ai.azure.com/anthropic/v1",
        "https://contoso.services.ai.azure.com/anthropic/v1/messages",
        "https://contoso.services.ai.azure.com/Anthropic/V1/Messages",
        " https://contoso.services.ai.azure.com/anthropic/v1/messages?trace=on ",
        "https://gateway.example.com/v1/acct/gw/anthropic",
    ] {
        assert_eq!(
            api_at(LlmType::AzureOpenAI, base_url),
            LlmType::Anthropic,
            "{base_url}"
        );
    }
    for base_url in [
        "",
        "https://contoso.services.ai.azure.com",
        "https://contoso.services.ai.azure.com/openai/v1",
        "https://contoso.services.ai.azure.com/anthropic-proxy",
        "https://contoso.services.ai.azure.com/anthropic/v2",
        "https://contoso.openai.azure.com/openai/deployments/claude-proxy",
        "https://contoso.openai.azure.com/openai/deployments/anthropic",
        "https://contoso.openai.azure.com/openai/deployments/anthropic/v1",
        "https://gateway.example.com/v1/messages",
        "https://anthropic/openai/v1",
    ] {
        assert_eq!(
            api_at(LlmType::AzureOpenAI, base_url),
            LlmType::AzureOpenAI,
            "{base_url}"
        );
    }
    // Every other type is asked over its own API, whatever its address.
    let gateway = "https://gateway.example.com/anthropic";
    for llm_type in [LlmType::OpenAICompatible, LlmType::OpenAI, LlmType::Ollama] {
        assert_eq!(api_at(llm_type, gateway), llm_type);
    }
}

#[tokio::test]
async fn every_base_url_of_the_foundry_guide_is_asked_where_the_guide_says() -> TestResult {
    let fake = Fake::start().await?;
    // The table "Base URL formats": what is typed, and where the requests go.
    let rows: Vec<(&str, &str)> = FOUNDRY_GUIDE
        .lines()
        .filter(|line| line.starts_with("| `https://"))
        .filter_map(|line| {
            let mut quoted = line.split('`').skip(1).step_by(2);
            Some((quoted.next()?, quoted.next()?))
        })
        .collect();
    assert_eq!(rows.len(), 5, "{rows:?}");

    for (typed, asked) in rows {
        // The guide's host, at the fake provider's port and without TLS.
        let rest = typed.strip_prefix("https://").ok_or("no https address")?;
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let base_url = format!("http://{host}:{}{path}", fake.port);
        // An answer in the words of both APIs.
        let mut both = claude_says_pong();
        both["choices"] = json!([{"message": {"content": "pong"}}]);
        fake.reply_json(StatusCode::OK, &both);

        let ask = request(
            foundry(base_url, Some("team-model")),
            vec![LLMMessage::user("ping")],
        );
        let answer = fake.client.complete(&ask).await?;
        assert_eq!(answer.content, "pong", "{typed}");
        let sent = fake.sent().pop().ok_or("nothing was sent")?;
        let sent_host = sent.headers.get("host").ok_or("no host")?.to_str()?;
        let went_to = format!(
            "https://{}{}",
            sent_host.trim_end_matches(&format!(":{}", fake.port)),
            sent.path_and_query
        );
        assert_eq!(went_to, asked, "{typed}");
        // Each API takes the resource's key under a name of its own.
        let speaks_anthropics_api = asked.ends_with("/messages");
        assert_eq!(
            sent.headers.contains_key("x-api-key"),
            speaks_anthropics_api
        );
        assert_eq!(sent.headers.contains_key("api-key"), !speaks_anthropics_api);
    }
    Ok(())
}

#[tokio::test]
async fn claude_in_microsoft_foundry_is_asked_and_read_as_anthropics_api_is() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply_json(
        StatusCode::OK,
        &json!({
            "content": [
                {"type": "text", "text": "I look at the deploys."},
                {"type": "tool_use", "id": "toolu_1", "name": "list_deploys", "input": {"service": "checkout"}}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 100, "cache_read_input_tokens": 900, "output_tokens": 20}
        }),
    );
    let mut ask = request(
        foundry(fake.base("/anthropic"), Some("team-claude")),
        vec![
            LLMMessage::system("You are an SRE."),
            LLMMessage::user("Why?"),
        ],
    );
    ask.max_tokens = Some(500);
    ask.tools = Some(vec![LLMToolDefinition {
        name: "list_deploys".to_string(),
        description: "Lists the deploys of a service.".to_string(),
        input_schema: json!({"type": "object", "properties": {"service": {"type": "string"}}}),
    }]);
    let answer = fake.client.complete(&ask).await?;

    let sent = fake.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path_and_query, "/anthropic/v1/messages");
    let header = |name: &str| {
        sent[0]
            .headers
            .get(name)
            .and_then(|value| value.to_str().ok())
    };
    assert_eq!(header("x-api-key"), Some("resource-key-1"));
    assert_eq!(header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(header("api-key"), None);
    let body = &sent[0].body;
    // The model is the deployment, by the name it was given.
    assert_eq!(body["model"], "team-claude");
    assert_eq!(body["system"][0]["text"], "You are an SRE.");
    assert_eq!(body["max_tokens"], 500);
    assert_eq!(body["tools"][0]["input_schema"]["type"], "object");

    assert_eq!(answer.content, "I look at the deploys.");
    assert_eq!(answer.stop_reason, Some(StopReason::ToolUse));
    let calls = answer.tool_calls.unwrap_or_default();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "list_deploys");
    assert_eq!(calls[0].arguments["service"], "checkout");
    let usage = answer.usage.unwrap_or_default();
    assert_eq!((usage.prompt_tokens, usage.completion_tokens), (1_000, 20));
    assert_eq!(usage.cached_input_tokens, Some(900));
    Ok(())
}

#[tokio::test]
async fn claude_in_microsoft_foundry_has_claudes_default_model_and_refusals() -> TestResult {
    let fake = Fake::start().await?;
    // With no Model Name it is the model the form shows, which chooses its own temperature and
    // is given room to think.
    fake.reply_json(StatusCode::OK, &claude_says_pong());
    let mut ask = request(
        foundry(fake.base("/anthropic/v1"), None),
        vec![LLMMessage::user("ping")],
    );
    ask.temperature = Some(0.2);
    ask.max_tokens = Some(500);
    let answer = fake.client.complete(&ask).await?;
    assert_eq!(answer.model_name.as_deref(), Some("claude-sonnet-5-5"));
    let sent = fake.sent();
    assert_eq!(sent[0].body["model"], "claude-sonnet-5-5");
    assert_eq!(sent[0].body.get("temperature"), None);
    assert_eq!(sent[0].body["max_tokens"], 500 + THINKING_ROOM_TOKENS);

    // A deployment whose name says nothing of its model is asked again without what it refuses.
    fake.reply_json(
        StatusCode::BAD_REQUEST,
        &json!({"type": "error", "error": {
            "type": "invalid_request_error",
            "message": "`temperature` is deprecated for this model."
        }}),
    );
    fake.reply_json(StatusCode::OK, &claude_says_pong());
    ask.llm_provider_config.model_name = Some("team-claude".to_string());
    assert_eq!(fake.client.complete(&ask).await?.content, "pong");
    let sent = fake.sent();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[1].body["temperature"], 0.2);
    assert_eq!(sent[2].body.get("temperature"), None);

    // The model declines a request in Claude's way, not in OpenAI's.
    fake.reply_json(
        StatusCode::OK,
        &json!({"content": [], "stop_reason": "refusal"}),
    );
    match fake.client.complete(&ask).await {
        Err(LlmError::Unanswered(message)) => assert!(
            message.starts_with("Anthropic declined this request"),
            "{message}"
        ),
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    Ok(())
}

#[tokio::test]
async fn a_failure_of_claude_in_microsoft_foundry_says_what_to_change_there() -> TestResult {
    let fake = Fake::start().await?;
    let ask = request(
        foundry(fake.base("/anthropic"), Some("team-claude")),
        vec![LLMMessage::user("ping")],
    );
    for (status, refusal, expected) in [
        (
            StatusCode::UNAUTHORIZED,
            json!({"error": {"code": "401", "message": "Access denied due to invalid subscription key."}}),
            "Azure did not accept the API key. Copy KEY 1 or KEY 2 from the Keys and Endpoint page of the same resource the Base URL points to.",
        ),
        (
            StatusCode::NOT_FOUND,
            json!({"error": {"code": "DeploymentNotFound", "message": "The API deployment for this resource does not exist."}}),
            "This resource has no deployment named \"team-claude\". Set Model Name to the deployment's name exactly as the Foundry portal shows it. A deployment created in the last few minutes may not be ready yet.",
        ),
        (
            StatusCode::NOT_FOUND,
            json!({"type": "error", "error": {"type": "not_found_error", "message": "model: team-claude"}}),
            "This resource has no deployment named \"team-claude\", or the Base URL is not its Anthropic API. Set Model Name to the deployment's name exactly as the Foundry portal shows it, and the Base URL to the resource's /anthropic address, such as https://<resource>.services.ai.azure.com/anthropic.",
        ),
    ] {
        fake.reply_json(status, &refusal);
        match fake.client.complete(&ask).await {
            Err(LlmError::ProviderHttp { hint, message, .. }) => {
                assert_eq!(hint.as_deref(), Some(expected));
                assert!(
                    message.starts_with(&format!("Azure OpenAI API error: {expected}")),
                    "{message}"
                );
            }
            other => return Err(format!("expected a provider error, got {other:?}").into()),
        }
    }

    // Without a key it is the resource's that is asked for, and nothing is sent.
    let asked_so_far = fake.sent().len();
    let mut without_key = ask.clone();
    without_key.llm_provider_config.api_key = None;
    assert_eq!(
        invalid_config(fake.client.complete(&without_key).await),
        "Azure OpenAI API key is required: KEY 1 or KEY 2 from the resource's Keys and Endpoint page in the Azure portal."
    );
    assert_eq!(fake.sent().len(), asked_so_far);
    Ok(())
}

#[tokio::test]
async fn a_deployment_that_somebody_called_anthropic_is_an_openai_deployment() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply_json(
        StatusCode::OK,
        &json!({"choices": [{"message": {"content": "pong"}}]}),
    );
    let ask = request(
        foundry(fake.base("/openai/deployments/anthropic"), None),
        vec![LLMMessage::user("ping")],
    );
    assert_eq!(fake.client.complete(&ask).await?.content, "pong");
    let sent = fake.sent();
    assert_eq!(
        sent[0].path_and_query,
        "/openai/deployments/anthropic/chat/completions?api-version=2024-10-21"
    );
    assert!(sent[0].headers.contains_key("api-key"));
    assert!(!sent[0].headers.contains_key("x-api-key"));
    assert_eq!(sent[0].body["model"], "gpt-4o");
    Ok(())
}
