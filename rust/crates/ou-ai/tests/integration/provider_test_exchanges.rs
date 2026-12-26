//! `POST /api/llm-provider/test` shows what it sent the provider and what came back (Node's
//! `LLMProviderExchangeRecorder`, issue #7080): the Test dialog's "Request and response", read
//! by `TestLLMProvider.test` from the answer's `exchanges` on success and on failure alike.
//!
//! The provider is a fake on 127.0.0.1 that the real model client (`LLMClient`) reaches. The
//! route checks a provider's address before anything is sent, with the server's DNS; the
//! client connects with its own, pinned. Here the route's lookup answers a public address and
//! the client's the loopback it may reach as an allowlisted host, so the test runs the route,
//! the client and the recorder as production does, against a provider on this machine.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_ai::store::memory::InMemoryAiStore;
use ou_ai::store::{LlmProviderRecord, LlmProviderStore};
use ou_ai::*;
use ou_http_kit::AllowlistEntry;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FAKE_HOST: &str = "llm-provider.test";
/// A name that the server's DNS finds in the server's own network.
const INTERNAL_HOST: &str = "vllm.internal.example.com";
const API_KEY: &str = "sk-proj-0123456789abcdefXYZ";

/// A request the fake provider was sent.
#[derive(Debug, Clone)]
struct Sent {
    method: Method,
    path: String,
    headers: HeaderMap,
    body: Value,
}

#[derive(Default)]
struct FakeProvider {
    sent: Mutex<Vec<Sent>>,
    replies: Mutex<VecDeque<(StatusCode, Value)>>,
}

async fn answer(State(fake): State<Arc<FakeProvider>>, request: Request) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let headers = request.headers().clone();
    let bytes = request
        .into_body()
        .collect()
        .await
        .map(|collected| collected.to_bytes())
        .unwrap_or_default();
    fake.sent.lock().push(Sent {
        method,
        path,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    });
    let (status, body) = fake.replies.lock().pop_front().unwrap_or((
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": {"message": "no reply scripted"}}),
    ));
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::SET_COOKIE, "session=provider-secret"),
        ],
        Body::from(body.to_string()),
    )
        .into_response()
}

/// The fake provider, and the app whose Test asks it.
struct Fixture {
    app: Router,
    port: u16,
    fake: Arc<FakeProvider>,
    providers: Arc<InMemoryAiStore>,
}

impl Fixture {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let fake = Arc::new(FakeProvider::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let provider_app = Router::new().fallback(answer).with_state(Arc::clone(&fake));
        tokio::spawn(async move {
            let _ = axum::serve(listener, provider_app).await;
        });

        let client_dns = StaticDnsLookup::new();
        client_dns.insert(FAKE_HOST, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        let client = LLMClient::new()
            .with_dns(Arc::new(client_dns))
            .with_extra_allowlist(vec![AllowlistEntry::ExactHost(FAKE_HOST.to_string())]);
        let route_dns = StaticDnsLookup::new();
        route_dns.insert(FAKE_HOST, vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 192))]);
        route_dns.insert(INTERNAL_HOST, vec![IpAddr::from([10, 0, 3, 7])]);

        let providers = Arc::new(InMemoryAiStore::new());
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
        let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
        let state = Arc::new(
            AiState::with_backends(
                LLMProviderConfig {
                    llm_type: LlmType::OpenAI,
                    api_key: None,
                    base_url: None,
                    model_name: None,
                    is_global_provider: false,
                    request_timeout_in_seconds: None,
                    azure_api_version: None,
                },
                billing,
                Arc::new(client),
            )
            .with_dns_lookup(Arc::new(route_dns))
            .with_llm_provider_store(Arc::clone(&providers) as Arc<dyn LlmProviderStore>),
        );
        Ok(Self {
            app: pipelines::build_test_pipelines_router_without_auth(state),
            port,
            fake,
            providers,
        })
    }

    /// Saves a project's provider at the fake, as the Dashboard's form saves it.
    fn save_provider(
        &self,
        llm_type: &str,
        model_name: Option<&str>,
        fast_model: Option<&str>,
    ) -> Uuid {
        let id = Uuid::new_v4();
        self.providers.put_provider(LlmProviderRecord {
            id,
            project_id: Some(Uuid::new_v4()),
            name: Some("Team provider".to_string()),
            llm_type: Some(llm_type.to_string()),
            api_key: Some(API_KEY.to_string()),
            base_url: Some(self.url("/v1")),
            model_name: model_name.map(str::to_string),
            fast_model_name: fast_model.map(str::to_string),
            ..LlmProviderRecord::default()
        });
        id
    }

    fn url(&self, path: &str) -> String {
        format!("http://{FAKE_HOST}:{}{path}", self.port)
    }

    fn reply(&self, status: StatusCode, body: Value) {
        self.fake.replies.lock().push_back((status, body));
    }

    fn sent(&self) -> Vec<Sent> {
        self.fake.sent.lock().clone()
    }

    /// The Dashboard's Test button: `{ llmProviderId }`.
    async fn test(
        &self,
        provider: Uuid,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/llm-provider/test")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "llmProviderId": provider.to_string() }).to_string(),
            ))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
    }
}

fn tool_call_answer() -> Value {
    json!({
        "model": "gpt-4o-2024-08-06",
        "choices": [{
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {"name": "connection_test_ping", "arguments": "{}"}
                }]
            },
            "finish_reason": "tool_calls"
        }]
    })
}

/// The key as the dialog shows it: its scheme, then its first and last four characters.
fn masked_key() -> String {
    format!("Bearer {}…{}", &API_KEY[..4], &API_KEY[API_KEY.len() - 4..])
}

#[tokio::test]
async fn a_passed_test_shows_the_request_and_the_providers_answer() -> TestResult {
    let fixture = Fixture::start().await?;
    let provider = fixture.save_provider("OpenAI", Some("gpt-4o"), None);
    fixture.reply(StatusCode::OK, tool_call_answer());

    let (status, reply) = fixture.test(provider).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["success"], json!(true));
    assert_eq!(reply["supportsToolCalling"], json!(true));

    // The provider was sent its key; the dialog is shown it masked.
    let sent = fixture.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].headers.get("authorization").map(|v| v.as_bytes()),
        Some(format!("Bearer {API_KEY}").as_bytes())
    );
    let exchanges = reply["exchanges"].as_array().ok_or("no exchanges")?;
    assert_eq!(exchanges.len(), 1, "{reply}");
    let exchange = &exchanges[0];
    assert_eq!(exchange["method"], json!("POST"));
    assert_eq!(exchange["url"], json!(fixture.url("/v1/chat/completions")));
    assert_eq!(
        exchange["requestHeaders"]["authorization"],
        json!(masked_key())
    );
    assert_eq!(
        exchange["requestHeaders"]["content-type"],
        json!("application/json")
    );
    // What was sent, as it was sent: the model, the prompt and the tool offered.
    assert_eq!(exchange["requestBody"], sent[0].body);
    assert_eq!(exchange["requestBody"]["model"], json!("gpt-4o"));
    assert_eq!(
        exchange["requestBody"]["tools"][0]["function"]["name"],
        json!("connection_test_ping")
    );
    // What came back, its cookie withheld.
    assert_eq!(exchange["statusCode"], json!(200));
    assert_eq!(exchange["responseBody"], tool_call_answer());
    assert_eq!(
        exchange["responseHeaders"]["set-cookie"],
        json!("[redacted]")
    );
    assert_eq!(
        exchange["responseHeaders"]["content-type"],
        json!("application/json")
    );
    assert!(exchange["durationMs"].is_u64());
    assert!(exchange.get("error").is_none());
    // The key is nowhere in what the dialog is given.
    assert!(!reply.to_string().contains(API_KEY));
    Ok(())
}

#[tokio::test]
async fn a_failed_test_shows_each_request_and_why_beside_its_verdict() -> TestResult {
    let fixture = Fixture::start().await?;
    let provider = fixture.save_provider("OpenAI", Some("gpt-4o"), None);
    // The provider refuses the key, and says which one it was sent.
    let refusal = json!({"error": {
        "message": format!("Incorrect API key provided: {API_KEY}."),
        "type": "invalid_request_error",
        "code": "invalid_api_key"
    }});
    // The prompt with the tool, its one retry absorbs nothing (401 is not retried), then the
    // plain prompt.
    fixture.reply(StatusCode::UNAUTHORIZED, refusal.clone());
    fixture.reply(StatusCode::UNAUTHORIZED, refusal);

    let (status, reply) = fixture.test(provider).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let message = reply["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("OpenAI did not accept the API key (HTTP 401)."),
        "{message}"
    );
    let exchanges = reply["exchanges"].as_array().ok_or("no exchanges")?;
    assert_eq!(exchanges.len(), 2, "{reply}");
    // The prompt that offered the tool, then the plain one.
    assert!(exchanges[0]["requestBody"]["tools"].is_array());
    assert!(exchanges[1]["requestBody"].get("tools").is_none());
    for exchange in exchanges {
        assert_eq!(exchange["statusCode"], json!(401));
        assert_eq!(
            exchange["responseBody"]["error"]["message"],
            json!(format!(
                "Incorrect API key provided: {}.",
                &masked_key()["Bearer ".len()..]
            ))
        );
    }
    // The exchanges never show the key; the verdict quotes the provider's own words, as Node's.
    assert!(!reply["exchanges"].to_string().contains(API_KEY));
    Ok(())
}

#[tokio::test]
async fn claude_in_microsoft_foundry_is_tested_as_it_is_used() -> TestResult {
    let fixture = Fixture::start().await?;
    let provider = Uuid::new_v4();
    fixture.providers.put_provider(LlmProviderRecord {
        id: provider,
        project_id: Some(Uuid::new_v4()),
        llm_type: Some("AzureOpenAI".to_string()),
        api_key: Some(API_KEY.to_string()),
        base_url: Some(fixture.url("/anthropic")),
        ..LlmProviderRecord::default()
    });
    fixture.reply(
        StatusCode::OK,
        json!({
            "content": [{"type": "tool_use", "id": "toolu_1", "name": "connection_test_ping", "input": {}}],
            "stop_reason": "tool_use"
        }),
    );

    let (status, reply) = fixture.test(provider).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["supportsToolCalling"], json!(true));
    assert_eq!(
        reply["message"],
        json!("Connection successful. The LLM provider responded to a test prompt and used tool calling. Model Name is empty, so it used claude-sonnet-5-5, the provider's default.")
    );
    let exchange = &reply["exchanges"][0];
    assert_eq!(
        exchange["url"],
        json!(fixture.url("/anthropic/v1/messages"))
    );
    // The dialog shows the header the key goes in, and never the key.
    assert!(exchange["requestHeaders"]["x-api-key"].is_string());
    assert!(!reply.to_string().contains(API_KEY));

    // What a refusal says is of the resource: its deployments and its address, then its keys.
    let not_found = json!({"type": "error", "error": {"type": "not_found_error", "message": "model: claude-sonnet-5-5"}});
    fixture.reply(StatusCode::NOT_FOUND, not_found.clone());
    fixture.reply(StatusCode::NOT_FOUND, not_found);
    let (status, reply) = fixture.test(provider).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(
        reply["message"],
        json!("This resource has no deployment named \"claude-sonnet-5-5\", or the Base URL is not its Anthropic API. Set Model Name to the deployment's name exactly as the Foundry portal shows it, and the Base URL to the resource's /anthropic address, such as https://<resource>.services.ai.azure.com/anthropic.\nAzure answered: model: claude-sonnet-5-5")
    );
    let refused = json!({"error": {"code": "401", "message": "Access denied due to invalid subscription key."}});
    fixture.reply(StatusCode::UNAUTHORIZED, refused.clone());
    fixture.reply(StatusCode::UNAUTHORIZED, refused);
    let (_, reply) = fixture.test(provider).await?;
    let message = reply["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with(
            "Azure did not accept the API key. Copy KEY 1 or KEY 2 from the Keys and Endpoint page"
        ),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn an_unreachable_provider_says_why_no_answer_came() -> TestResult {
    let fixture = Fixture::start().await?;
    // Nothing listens on a port that was just let go.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let closed = listener.local_addr()?.port();
    drop(listener);
    let id = Uuid::new_v4();
    fixture.providers.put_provider(LlmProviderRecord {
        id,
        project_id: Some(Uuid::new_v4()),
        llm_type: Some("OpenAI".to_string()),
        api_key: Some(API_KEY.to_string()),
        base_url: Some(format!("http://{FAKE_HOST}:{closed}/v1")),
        model_name: Some("gpt-4o".to_string()),
        ..LlmProviderRecord::default()
    });

    let (status, reply) = fixture.test(id).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let exchanges = reply["exchanges"].as_array().ok_or("no exchanges")?;
    assert_eq!(exchanges.len(), 2, "{reply}");
    for exchange in exchanges {
        assert!(exchange.get("statusCode").is_none(), "{exchange}");
        assert!(exchange.get("responseBody").is_none(), "{exchange}");
        let error = exchange["error"].as_str().unwrap_or_default();
        assert!(error.starts_with("OpenAI API request failed"), "{error}");
        assert_eq!(
            exchange["requestHeaders"]["authorization"],
            json!(masked_key())
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_fast_model_and_the_servers_model_list_are_shown_too() -> TestResult {
    let fixture = Fixture::start().await?;
    // An OpenAI-compatible server with a blank Model Name: the server is asked which models it
    // serves, and the first is tested; then the Fast Model Name, which it does not serve.
    let provider = fixture.save_provider("OpenAICompatible", None, Some("tiny-model"));
    fixture.reply(
        StatusCode::OK,
        json!({"object": "list", "data": [{"id": "served-model"}, {"id": "other-model"}]}),
    );
    fixture.reply(StatusCode::OK, tool_call_answer());
    fixture.reply(
        StatusCode::NOT_FOUND,
        json!({"error": {"message": "The model `tiny-model` does not exist."}}),
    );

    let (status, reply) = fixture.test(provider).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let message = reply["message"].as_str().unwrap_or_default();
    assert!(
        message
            .starts_with("The Model Name answered, but the Fast Model Name, tiny-model, did not."),
        "{message}"
    );

    let sent = fixture.sent();
    assert_eq!(
        sent.iter()
            .map(|request| (request.method.as_str(), request.path.as_str()))
            .collect::<Vec<_>>(),
        [
            ("GET", "/v1/models"),
            ("POST", "/v1/chat/completions"),
            ("POST", "/v1/chat/completions"),
        ]
    );
    assert_eq!(sent[1].body["model"], json!("served-model"));
    assert_eq!(sent[2].body["model"], json!("tiny-model"));

    let exchanges = reply["exchanges"].as_array().ok_or("no exchanges")?;
    assert_eq!(exchanges.len(), 3, "{reply}");
    assert_eq!(exchanges[0]["method"], json!("GET"));
    assert_eq!(exchanges[0]["url"], json!(fixture.url("/v1/models")));
    assert!(exchanges[0].get("requestBody").is_none());
    assert_eq!(
        exchanges[0]["requestHeaders"]["authorization"],
        json!(masked_key())
    );
    assert_eq!(
        exchanges[0]["responseBody"]["data"][0]["id"],
        json!("served-model")
    );
    assert_eq!(exchanges[1]["requestBody"]["model"], json!("served-model"));
    assert_eq!(exchanges[2]["requestBody"]["model"], json!("tiny-model"));
    assert_eq!(exchanges[2]["statusCode"], json!(404));
    Ok(())
}

#[tokio::test]
async fn a_test_refused_before_it_asks_shows_no_exchange() -> TestResult {
    let fixture = Fixture::start().await?;
    // A provider whose address is private is refused before anything is sent.
    let id = Uuid::new_v4();
    fixture.providers.put_provider(LlmProviderRecord {
        id,
        project_id: Some(Uuid::new_v4()),
        llm_type: Some("OpenAI".to_string()),
        api_key: Some(API_KEY.to_string()),
        base_url: Some("http://10.0.0.5:8000/v1".to_string()),
        model_name: Some("gpt-4o".to_string()),
        ..LlmProviderRecord::default()
    });
    let (status, reply) = fixture.test(id).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["exchanges"], json!([]));
    assert!(fixture.sent().is_empty());

    // A provider without a type is refused in its own words, with nothing to show.
    let id = Uuid::new_v4();
    fixture.providers.put_provider(LlmProviderRecord {
        id,
        project_id: Some(Uuid::new_v4()),
        api_key: Some(API_KEY.to_string()),
        ..LlmProviderRecord::default()
    });
    let (status, reply) = fixture.test(id).await?;
    assert_eq!(
        (status, reply["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("LLM Provider configuration is incomplete. Please set the provider type.")
        )
    );
    assert!(reply.get("exchanges").is_none(), "{reply}");
    Ok(())
}

/// `#17279`: the Test button is not to tell which names the server's own network has.
#[tokio::test]
async fn a_test_says_the_same_of_an_internal_name_and_of_one_that_does_not_exist() -> TestResult {
    let fixture = Fixture::start().await?;
    let mut replies = Vec::new();
    for host in [INTERNAL_HOST, "vllm.missing.example.com"] {
        let id = Uuid::new_v4();
        fixture.providers.put_provider(LlmProviderRecord {
            id,
            project_id: Some(Uuid::new_v4()),
            llm_type: Some("OpenAI".to_string()),
            api_key: Some(API_KEY.to_string()),
            base_url: Some(format!("http://{host}:8000/v1")),
            model_name: Some("gpt-4o".to_string()),
            ..LlmProviderRecord::default()
        });
        replies.push(fixture.test(id).await?);
    }
    assert_eq!(replies[0], replies[1]);
    assert_eq!(
        replies[0].1["message"],
        "OneUptime could not reach OpenAI: the LLM provider could not be reached. Check the Base URL, and that the OneUptime server can reach it."
    );
    Ok(())
}
