//! A request its provider refused, adapted to what the endpoint accepts and sent again, as
//! Node's `LLMService` adapts it (`getRequestAdaptationForError`,
//! `getAdaptationDroppingRejectedParameter`, `getAdaptationLeavingOutPromptCache`,
//! `rememberThinkingModelIfReasoned`), reading the provider's words as
//! `RejectedRequestParameter` reads them (packages/Common/Server/Utils/LLM/). The vectors are
//! those of `RejectedRequestParameter.test.ts`, `LLMServiceModelCompatibility.test.ts`,
//! `LLMServiceAnthropicCurrentModels.test.ts` and `LLMServiceConversationCache.test.ts`
//! (packages/Common/Tests/Server/Utils/AI/), each refusal sent by a fake provider.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_ai::rejected_parameter::{find_in, says_parameter_is_not_accepted};
use ou_ai::*;
use ou_http_kit::AllowlistEntry;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FAKE_HOST: &str = "mock-llm.test";

/// A model no hint knows: what it takes, its endpoint says.
const GATEWAY_MODEL: &str = "prod-claude";

const SAMPLING: [&str; 3] = ["temperature", "top_p", "top_k"];

/// What the fake provider is sent, and what it answers, in order.
#[derive(Default)]
struct Script {
    sent: Mutex<Vec<Value>>,
    replies: Mutex<VecDeque<(StatusCode, String)>>,
    /// The answer once the replies run out.
    then: Mutex<Option<(StatusCode, String)>>,
}

async fn answer(State(script): State<Arc<Script>>, request: Request) -> Response {
    let bytes = request
        .into_body()
        .collect()
        .await
        .map(|collected| collected.to_bytes())
        .unwrap_or_default();
    script
        .sent
        .lock()
        .push(serde_json::from_slice(&bytes).unwrap_or(Value::Null));
    let next = script.replies.lock().pop_front();
    let (status, body) = next
        .or_else(|| script.then.lock().clone())
        .unwrap_or((StatusCode::INTERNAL_SERVER_ERROR, "no reply".to_string()));
    (
        status,
        [("content-type", "application/json")],
        Body::from(body),
    )
        .into_response()
}

/// A provider on 127.0.0.1 answering what it is scripted to.
struct Fake {
    port: u16,
    script: Arc<Script>,
    client: LLMClient,
}

impl Fake {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let script = Arc::new(Script::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&script));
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
            script,
            client,
        })
    }

    fn reply(&self, status: StatusCode, body: &Value) {
        self.script
            .replies
            .lock()
            .push_back((status, body.to_string()));
    }

    fn always(&self, status: StatusCode, body: &Value) {
        *self.script.then.lock() = Some((status, body.to_string()));
    }

    fn sent(&self) -> Vec<Value> {
        self.script.sent.lock().clone()
    }

    fn body(&self, index: usize) -> Value {
        self.sent().get(index).cloned().unwrap_or(Value::Null)
    }

    fn provider(&self, llm_type: LlmType, path: &str, model: &str) -> LLMProviderConfig {
        LLMProviderConfig {
            llm_type,
            api_key: Some(["test", "key"].join("-")),
            base_url: Some(format!("http://{FAKE_HOST}:{}{path}", self.port)),
            model_name: Some(model.to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        }
    }

    /// Node's `AZURE_CONFIG`, on this provider: a deployment named as its operator liked.
    fn azure(&self, deployment: &str) -> LLMProviderConfig {
        self.provider(
            LlmType::AzureOpenAI,
            &format!("/openai/deployments/{deployment}"),
            deployment,
        )
    }

    async fn ask(&self, request: &LLMCompletionRequest) -> Result<String, LlmError> {
        self.client
            .complete(request)
            .await
            .map(|answer| answer.content)
    }
}

fn request(provider: LLMProviderConfig) -> LLMCompletionRequest {
    LLMCompletionRequest {
        project_id: None,
        messages: vec![
            LLMMessage::system("You are a connection test."),
            LLMMessage::user("Reply with the word: OK"),
        ],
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

fn with(
    provider: LLMProviderConfig,
    max_tokens: Option<u32>,
    temperature: Option<f64>,
    additional: Value,
) -> LLMCompletionRequest {
    LLMCompletionRequest {
        project_id: None,
        max_tokens,
        temperature,
        additional_params: additional.as_object().cloned(),
        ..request(provider)
    }
}

fn openai_ok() -> Value {
    json!({"choices": [{"message": {"content": "OK"}, "finish_reason": "stop"}]})
}

fn anthropic_ok() -> Value {
    json!({
        "content": [{"type": "text", "text": "OK"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 5, "output_tokens": 1}
    })
}

/// An OpenAI refusal, as the API sends one.
fn openai_error(message: &str, param: Value, code: Value) -> Value {
    json!({"error": {"message": message, "type": "invalid_request_error", "param": param, "code": code}})
}

/// The refusal an o-series or gpt-5 deployment answers `max_tokens` with.
fn max_tokens_unsupported() -> Value {
    openai_error(
        "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
        json!("max_tokens"),
        json!("unsupported_parameter"),
    )
}

/// Older models, and Azure API versions before 2024-08-01-preview: no param, no code.
fn max_completion_tokens_unrecognized() -> Value {
    openai_error(
        "Unrecognized request argument supplied: max_completion_tokens",
        Value::Null,
        Value::Null,
    )
}

fn temperature_unsupported() -> Value {
    openai_error(
        "Unsupported value: 'temperature' does not support 0 with this model. Only the default (1) value is supported.",
        json!("temperature"),
        json!("unsupported_value"),
    )
}

fn parameter_unsupported(param: &str) -> Value {
    openai_error(
        &format!("Unsupported parameter: '{param}' is not supported with this model."),
        json!(param),
        json!("unsupported_parameter"),
    )
}

/// An Anthropic refusal, as the API sends one.
fn anthropic_error(message: &str) -> Value {
    json!({
        "type": "error",
        "error": {"type": "invalid_request_error", "message": message},
        "request_id": "req_test"
    })
}

const TEMPERATURE_DEPRECATED: &str = "`temperature` is deprecated for this model.";

fn status_of(failed: &Result<String, LlmError>) -> Option<u16> {
    match failed {
        Err(LlmError::ProviderHttp { status, .. }) => Some(*status),
        _ => None,
    }
}

fn message_of(failed: &Result<String, LlmError>) -> String {
    match failed {
        Err(LlmError::ProviderHttp { message, .. }) => message.clone(),
        other => format!("not a provider error: {other:?}"),
    }
}

#[test]
fn an_error_in_words_names_the_parameter_it_refuses() {
    let rejected = |text: &str| find_in(text, SAMPLING);
    for (text, expected) in [
        // Anthropic.
        ("`temperature` is deprecated for this model.", "temperature"),
        ("`top_p` is deprecated for this model.", "top_p"),
        ("`top_k` is deprecated for this model.", "top_k"),
        // OpenAI's two codes for the same thing.
        ("Unsupported parameter: 'top_p' is not supported with this model.", "top_p"),
        (
            "Unsupported value: 'temperature' does not support 0.7 with this model. Only the default (1) value is supported.",
            "temperature",
        ),
        // Azure OpenAI, singular and plural.
        ("Unrecognized request argument supplied: top_k", "top_k"),
        ("Unrecognized request arguments supplied: top_k, temperature", "top_k"),
        // Databricks in front of Bedrock.
        (
            "Model us.anthropic.claude-opus-4-7 does not support the temperature parameter.",
            "temperature",
        ),
        // Pydantic, as FastAPI gateways answer an unknown field.
        ("top_k: Extra inputs are not permitted", "top_k"),
        (
            r#"{"detail":[{"loc":["body","top_k"],"msg":"extra fields not permitted","type":"value_error.extra"}]}"#,
            "top_k",
        ),
        // LiteLLM passing Anthropic's words on inside its own.
        (
            r#"litellm.BadRequestError: AnthropicException - {"type":"error","error":{"type":"invalid_request_error","message":"`temperature` is deprecated for this model."}}. Received Model Group=claude-opus-4-7"#,
            "temperature",
        ),
        ("temperature is no longer supported for this model", "temperature"),
        ("This model doesn't support top_p.", "top_p"),
        ("Parameter 'top_k' is unsupported for claude-haiku-5-5", "top_k"),
        ("top_k is unrecognised", "top_k"),
        ("We don't support top_k", "top_k"),
        ("top_p: models did not support it", "top_p"),
        ("top_p is no longer accepted", "top_p"),
        ("top_p is no longer available", "top_p"),
        ("Models do not support top_p", "top_p"),
    ] {
        assert_eq!(rejected(text), Some(expected), "{text}");
    }

    // The wording may be in any case; the parameter is named as written.
    assert_eq!(
        rejected("`temperature` IS DEPRECATED FOR THIS MODEL."),
        Some("temperature")
    );
    assert_eq!(rejected("TEMPERATURE IS DEPRECATED FOR THIS MODEL"), None);
    // The parameter named first is the one refused.
    assert_eq!(
        rejected("Unrecognized request arguments supplied: top_p, top_k"),
        Some("top_p")
    );
    assert_eq!(
        rejected("top_k is not supported; neither is temperature"),
        Some("top_k")
    );

    for text in [
        // A value out of range.
        "temperature: Input should be less than or equal to 1",
        "temperature: range: 0..1",
        "top_p must be between 0 and 1",
        "Invalid value for top_k: -3",
        // Two parameters that cannot be sent together.
        "`temperature` and `top_p` cannot both be specified for this model. Please use only one.",
        // Refusals of what is no sampling parameter.
        r#""thinking.type.disabled" is not supported for this model. Use "thinking.type.adaptive" and "output_config.effort" to control thinking behavior."#,
        r#"tool_choice: type "tool" and "any" are not supported for this model."#,
        "'claude-opus-5-5' does not support tool types: computer_20251124.",
        "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
        // Nothing about parameters at all.
        "model: claude-sonnet-9-9",
        "invalid x-api-key",
        "Number of request tokens has exceeded your per-minute rate limit",
        "prompt is too long: 250000 tokens > 200000 maximum",
        "",
        // A phrase inside a longer word is not the phrase.
        "top_k is unsupportedly slow",
        "top_k is xdeprecated",
    ] {
        assert_eq!(rejected(text), None, "{text}");
    }

    // A parameter the request did not carry cannot be the one refused.
    assert_eq!(
        find_in("`top_k` is deprecated for this model.", ["temperature"]),
        None
    );
    // A name inside a longer name is not that parameter...
    assert_eq!(find_in("top_p_threshold is not supported", ["top_p"]), None);
    assert_eq!(
        find_in("max_temperature is not supported", ["temperature"]),
        None
    );
    // ...but the same text naming it on its own still counts.
    assert_eq!(
        find_in(
            "max_temperature and temperature are not supported",
            ["temperature"]
        ),
        Some("temperature")
    );
    // Beside a character no name has, a name stands alone.
    assert_eq!(
        find_in("«top_p» is not supported", ["top_p"]),
        Some("top_p")
    );
    assert_eq!(find_in("ätop_p is not supported", ["top_p"]), Some("top_p"));
    // No candidates, no answer; an empty name is never named.
    assert_eq!(find_in(TEMPERATURE_DEPRECATED, []), None);
    assert_eq!(find_in(TEMPERATURE_DEPRECATED, [""]), None);

    assert!(says_parameter_is_not_accepted(
        "`temperature` IS DEPRECATED for this model."
    ));
    assert!(says_parameter_is_not_accepted(
        "Extra inputs are not permitted"
    ));
    assert!(!says_parameter_is_not_accepted(
        "temperature: Input should be less than or equal to 1"
    ));
}

#[test]
fn a_providers_words_are_read_where_nodes_client_reads_them() {
    let read = |body: &str| provider_error_text(body.as_bytes());
    // HTTPErrorResponse.message: the first of data, message and error that says something.
    assert_eq!(
        read(
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"`top_k` is deprecated"}}"#
        ),
        "`top_k` is deprecated"
    );
    assert_eq!(
        read(r#"{"error_code":"BAD_REQUEST","message":"no temperature"}"#),
        "no temperature"
    );
    assert_eq!(read(r#"{"error":"plain","data":"first"}"#), "first");
    assert_eq!(
        read(r#"{"message":"","error":"after an empty message"}"#),
        "after an empty message"
    );
    assert_eq!(
        read(r#"{"error":{"message":null,"error":"nested"}}"#),
        "nested"
    );
    // An object that states no text of its own is its JSON, as it was written.
    assert_eq!(
        read(r#"{"error": {"code": 42, "a": 1}}"#),
        r#"{"code":42,"a":1}"#
    );
    assert_eq!(
        read(r#"{"error":{"message":"","error":"not read"}}"#),
        r#"{"message":"","error":"not read"}"#
    );
    assert_eq!(read(r#"{"error":{"message":5}}"#), r#"{"message":5}"#);
    assert_eq!(read(r#"{"error":[1, 2]}"#), "[1,2]");
    assert_eq!(read(r#"{"error":true}"#), "true");
    assert_eq!(read(r#"{"error":0}"#), "0");
    // An answer stating nothing is its whole JSON, its keys in order.
    assert_eq!(
        read(
            r#"{"detail": [{"type": "extra_forbidden", "loc": ["body", "top_k"], "msg": "Extra inputs are not permitted"}]}"#
        ),
        r#"{"detail":[{"type":"extra_forbidden","loc":["body","top_k"],"msg":"Extra inputs are not permitted"}]}"#
    );
    assert_eq!(read(r#"{"error":null,"x":1}"#), r#"{"error":null,"x":1}"#);
    assert_eq!(read("[1, 2]"), "[1,2]");
    assert_eq!(read("42"), "42");
    // Text is its words: kept as { data: text } by Node's client.
    assert_eq!(
        read("Unrecognized request argument supplied: top_k"),
        "Unrecognized request argument supplied: top_k"
    );
    assert_eq!(read(r#""in quotes""#), "in quotes");
    assert_eq!(read(r#"{"broken": "#), r#"{"broken": "#);
    assert_eq!(read(""), r#"{"data":""}"#);
    assert_eq!(read(r#""""#), r#"{"data":""}"#);
}

#[tokio::test]
async fn max_tokens_refused_is_sent_as_max_completion_tokens_and_remembered() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply(StatusCode::BAD_REQUEST, &max_tokens_unsupported());
    fake.always(StatusCode::OK, &openai_ok());
    let azure = fake.azure("my-deployment");
    assert_eq!(
        fake.ask(&with(azure.clone(), Some(16), None, json!({})))
            .await?,
        "OK"
    );
    assert_eq!(fake.sent().len(), 2);
    // The first in the old spelling, the second in the new, the cap kept.
    assert_eq!(fake.body(0)["max_tokens"], 16);
    assert_eq!(fake.body(0).get("max_completion_tokens"), None);
    assert_eq!(fake.body(1)["max_completion_tokens"], 16);
    assert_eq!(fake.body(1).get("max_tokens"), None);

    // The next completion is right the first time.
    fake.ask(&with(azure.clone(), Some(32), None, json!({})))
        .await?;
    assert_eq!(fake.sent().len(), 3);
    assert_eq!(fake.body(2)["max_completion_tokens"], 32);
    assert_eq!(fake.body(2).get("max_tokens"), None);

    // Another deployment, or the same name at another resource, is asked afresh.
    fake.ask(&with(
        fake.azure("other-deployment"),
        Some(16),
        None,
        json!({}),
    ))
    .await?;
    assert_eq!(fake.body(3)["max_tokens"], 16);
    let elsewhere = LLMProviderConfig {
        base_url: azure
            .base_url
            .map(|base| base.replace("/openai/", "/other/openai/")),
        ..azure
    };
    fake.ask(&with(elsewhere, Some(16), None, json!({})))
        .await?;
    assert_eq!(fake.body(4)["max_tokens"], 16);
    Ok(())
}

#[tokio::test]
async fn refused_parameters_are_left_out_one_at_a_time_and_remembered() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply(StatusCode::BAD_REQUEST, &max_tokens_unsupported());
    fake.reply(StatusCode::BAD_REQUEST, &temperature_unsupported());
    fake.always(StatusCode::OK, &openai_ok());
    let ask = with(fake.azure("my-deployment"), Some(16), Some(0.0), json!({}));
    assert_eq!(fake.ask(&ask).await?, "OK");
    assert_eq!(fake.sent().len(), 3);
    assert_eq!(fake.body(1)["max_completion_tokens"], 16);
    assert_eq!(fake.body(1)["temperature"], 0.0);
    assert_eq!(fake.body(2)["max_completion_tokens"], 16);
    assert_eq!(fake.body(2).get("temperature"), None);
    // Both halves of what was learned are remembered: the spelling and the drop.
    fake.ask(&ask).await?;
    assert_eq!(fake.sent().len(), 4);
    assert_eq!(fake.body(3)["max_completion_tokens"], 16);
    assert_eq!(fake.body(3).get("temperature"), None);
    Ok(())
}

#[tokio::test]
async fn a_chain_longer_than_four_refusals_is_followed_to_its_end() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply(StatusCode::BAD_REQUEST, &max_tokens_unsupported());
    for param in [
        "temperature",
        "top_p",
        "frequency_penalty",
        "presence_penalty",
    ] {
        fake.reply(StatusCode::BAD_REQUEST, &parameter_unsupported(param));
    }
    fake.reply(StatusCode::OK, &openai_ok());
    let ask = with(
        fake.azure("prod"),
        Some(16),
        Some(0.0),
        json!({"top_p": 0.9, "frequency_penalty": 0.2, "presence_penalty": 0.2}),
    );
    assert_eq!(fake.ask(&ask).await?, "OK");
    assert_eq!(fake.sent().len(), 6);
    let last = fake.body(5);
    assert_eq!(last["max_completion_tokens"], 16);
    for param in [
        "temperature",
        "top_p",
        "frequency_penalty",
        "presence_penalty",
    ] {
        assert_eq!(last.get(param), None, "{param}");
    }
    Ok(())
}

#[tokio::test]
async fn max_completion_tokens_refused_goes_back_to_max_tokens_once() -> TestResult {
    let fake = Fake::start().await?;
    // A gpt-5 deployment behind an endpoint that knows only max_tokens: no room to think either.
    fake.reply(
        StatusCode::BAD_REQUEST,
        &max_completion_tokens_unrecognized(),
    );
    fake.reply(StatusCode::OK, &openai_ok());
    let ask = |fake: &Fake| with(fake.azure("gpt-5-mini"), Some(16), None, json!({}));
    assert_eq!(fake.ask(&ask(&fake)).await?, "OK");
    assert_eq!(
        fake.body(0)["max_completion_tokens"],
        16 + THINKING_ROOM_TOKENS
    );
    assert_eq!(fake.body(1)["max_tokens"], 16);
    assert_eq!(fake.body(1).get("max_completion_tokens"), None);

    // The plural wording says the same.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &openai_error(
            "Unrecognized request arguments supplied: max_completion_tokens, reasoning_effort",
            Value::Null,
            Value::Null,
        ),
    );
    fake.reply(StatusCode::OK, &openai_ok());
    assert_eq!(fake.ask(&ask(&fake)).await?, "OK");
    assert_eq!(fake.body(1)["max_tokens"], 16);

    // An endpoint refusing both spellings has each tried once, then its own words.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &max_completion_tokens_unrecognized(),
    );
    fake.always(StatusCode::BAD_REQUEST, &max_tokens_unsupported());
    let failed = fake.ask(&ask(&fake)).await;
    assert!(
        message_of(&failed).starts_with("Azure OpenAI API error"),
        "{failed:?}"
    );
    assert_eq!(fake.sent().len(), 2);

    // Also when the name says nothing and Additional Parameters chose the new spelling.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &max_completion_tokens_unrecognized(),
    );
    fake.always(StatusCode::BAD_REQUEST, &max_tokens_unsupported());
    let failed = fake
        .ask(&with(
            fake.azure("prod"),
            Some(16),
            None,
            json!({"max_completion_tokens": 4000}),
        ))
        .await;
    assert_eq!(status_of(&failed), Some(400));
    assert_eq!(fake.sent().len(), 2);
    assert!(fake.body(0).get("max_completion_tokens").is_some());
    assert!(fake.body(1).get("max_tokens").is_some());
    Ok(())
}

#[tokio::test]
async fn a_refused_spelling_the_request_did_not_send_is_asked_again() -> TestResult {
    // A request with no output cap sends neither spelling, so neither counts as tried: the
    // refusal of max_tokens is followed, as Node follows it, though the request stays the same.
    let fake = Fake::start().await?;
    fake.reply(StatusCode::BAD_REQUEST, &max_tokens_unsupported());
    fake.reply(StatusCode::OK, &openai_ok());
    let ask = with(
        fake.provider(LlmType::OpenAI, "/v1", "o3-mini"),
        None,
        None,
        json!({}),
    );
    assert_eq!(fake.ask(&ask).await?, "OK");
    assert_eq!(fake.sent().len(), 2);
    for index in 0..2 {
        assert_eq!(fake.body(index).get("max_tokens"), None);
        assert_eq!(fake.body(index).get("max_completion_tokens"), None);
    }
    Ok(())
}

#[tokio::test]
async fn refusals_that_no_change_of_parameter_fixes_are_the_answer() -> TestResult {
    // A max_tokens too large: renaming it would bury the provider's words.
    let fake = Fake::start().await?;
    fake.always(
        StatusCode::BAD_REQUEST,
        &openai_error(
            "max_tokens is too large: 200000. This model supports at most 16384 completion tokens.",
            json!("max_tokens"),
            Value::Null,
        ),
    );
    let failed = fake
        .ask(&with(fake.azure("gpt-4o"), Some(200_000), None, json!({})))
        .await;
    assert!(
        message_of(&failed).contains("max_tokens is too large"),
        "{failed:?}"
    );
    assert_eq!(fake.sent().len(), 1);

    // A refusal of the key.
    let fake = Fake::start().await?;
    fake.always(
        StatusCode::UNAUTHORIZED,
        &openai_error(
            "Incorrect API key provided.",
            Value::Null,
            json!("invalid_api_key"),
        ),
    );
    let failed = fake
        .ask(&with(
            fake.azure("my-deployment"),
            Some(16),
            None,
            json!({}),
        ))
        .await;
    assert_eq!(status_of(&failed), Some(401));
    assert_eq!(fake.sent().len(), 1);

    // OpenAI's param and code are read on any status; words only on a 400 or a 422.
    let fake = Fake::start().await?;
    fake.reply(StatusCode::NOT_FOUND, &parameter_unsupported("top_p"));
    fake.always(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({"error": {"message": "temperature is not supported right now"}}),
    );
    let failed = fake
        .ask(&with(
            fake.azure("gpt-4o"),
            None,
            Some(0.2),
            json!({"top_p": 0.5}),
        ))
        .await;
    assert_eq!(status_of(&failed), Some(500));
    assert_eq!(fake.sent().len(), 2);
    assert_eq!(fake.body(1).get("top_p"), None);
    assert_eq!(fake.body(1)["temperature"], 0.2);
    Ok(())
}

#[tokio::test]
async fn a_request_that_still_fails_is_not_remembered() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply(StatusCode::BAD_REQUEST, &max_tokens_unsupported());
    fake.reply(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({"error": {"message": "upstream boom"}}),
    );
    fake.always(StatusCode::OK, &openai_ok());
    let ask = with(fake.azure("my-deployment"), Some(16), None, json!({}));
    let failed = fake.ask(&ask).await;
    assert_eq!(status_of(&failed), Some(500));
    // The new spelling was never seen to work.
    fake.ask(&ask).await?;
    assert_eq!(fake.body(2)["max_tokens"], 16);
    Ok(())
}

#[tokio::test]
async fn an_endpoint_that_keeps_refusing_is_asked_at_most_fifteen_times() -> TestResult {
    // It names max_tokens to a request that sends no cap: each refusal is adapted to again.
    let fake = Fake::start().await?;
    fake.always(StatusCode::BAD_REQUEST, &max_tokens_unsupported());
    let failed = fake
        .ask(&with(fake.azure("my-deployment"), None, None, json!({})))
        .await;
    assert_eq!(status_of(&failed), Some(400));
    assert_eq!(MAX_REQUEST_ADAPTATION_ATTEMPTS, 14);
    assert_eq!(fake.sent().len(), 1 + MAX_REQUEST_ADAPTATION_ATTEMPTS);
    Ok(())
}

#[tokio::test]
async fn a_gateways_words_leave_the_parameter_out() -> TestResult {
    // LiteLLM passes Anthropic's 400 on inside its own error, with no param.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &openai_error(
            r#"litellm.BadRequestError: AnthropicException - {"type":"error","error":{"type":"invalid_request_error","message":"`temperature` is deprecated for this model."}}. Received Model Group=team-claude"#,
            Value::Null,
            json!("400"),
        ),
    );
    fake.reply(StatusCode::OK, &openai_ok());
    let compatible = fake.provider(LlmType::OpenAICompatible, "/v1", "team-claude");
    assert_eq!(
        fake.ask(&with(compatible.clone(), None, Some(0.2), json!({})))
            .await?,
        "OK"
    );
    assert_eq!(fake.body(0)["temperature"], 0.2);
    assert_eq!(fake.body(1).get("temperature"), None);

    // top_k refused through OpenAI's param field.
    let fake = Fake::start().await?;
    fake.reply(StatusCode::BAD_REQUEST, &parameter_unsupported("top_k"));
    fake.reply(StatusCode::OK, &openai_ok());
    let openai = fake.provider(LlmType::OpenAI, "/v1", "gpt-4o");
    fake.ask(&with(openai, None, None, json!({"top_k": 40})))
        .await?;
    assert_eq!(fake.sent().len(), 2);
    assert_eq!(fake.body(1).get("top_k"), None);

    // A FastAPI gateway's 422.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::UNPROCESSABLE_ENTITY,
        &json!({"detail": [{"type": "extra_forbidden", "loc": ["body", "top_k"], "msg": "Extra inputs are not permitted"}]}),
    );
    fake.reply(StatusCode::OK, &openai_ok());
    let compatible = fake.provider(LlmType::OpenAICompatible, "/v1", "local");
    fake.ask(&with(compatible, None, None, json!({"top_k": 40})))
        .await?;
    assert_eq!(fake.body(1).get("top_k"), None);
    Ok(())
}

#[tokio::test]
async fn ollama_is_asked_once() -> TestResult {
    let fake = Fake::start().await?;
    fake.always(
        StatusCode::BAD_REQUEST,
        &json!({"error": {"message": "temperature is not supported", "param": "temperature", "code": "unsupported_parameter"}}),
    );
    let ollama = fake.provider(LlmType::Ollama, "", "llama3.1");
    let failed = fake.ask(&with(ollama, None, Some(0.2), json!({}))).await;
    assert_eq!(status_of(&failed), Some(400));
    assert_eq!(fake.sent().len(), 1);
    Ok(())
}

fn anthropic(fake: &Fake, model: &str) -> LLMProviderConfig {
    fake.provider(LlmType::Anthropic, "", model)
}

#[tokio::test]
async fn anthropic_refusals_leave_out_one_sampling_parameter_at_a_time() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &anthropic_error(TEMPERATURE_DEPRECATED),
    );
    fake.reply(
        StatusCode::BAD_REQUEST,
        &anthropic_error("`top_k` is deprecated for this model."),
    );
    fake.always(StatusCode::OK, &anthropic_ok());
    let ask = with(
        anthropic(&fake, GATEWAY_MODEL),
        Some(512),
        Some(0.2),
        json!({"top_k": 40, "metadata": {"user_id": "u-1"}}),
    );
    assert_eq!(fake.ask(&ask).await?, "OK");
    assert_eq!(fake.sent().len(), 3);
    assert_eq!(fake.body(0)["temperature"], 0.2);
    // Only the refused parameter changed.
    let mut first = fake.body(0);
    if let Some(first) = first.as_object_mut() {
        first.remove("temperature");
    }
    assert_eq!(fake.body(1), first);
    assert_eq!(fake.body(1)["top_k"], 40);
    let last = fake.body(2);
    for param in SAMPLING {
        assert_eq!(last.get(param), None, "{param}");
    }
    assert_eq!(last["metadata"], json!({"user_id": "u-1"}));

    // Remembered: the next completion goes right the first time.
    fake.ask(&ask).await?;
    assert_eq!(fake.sent().len(), 4);
    assert_eq!(fake.body(3).get("temperature"), None);
    assert_eq!(fake.body(3).get("top_k"), None);
    // Not for another model, nor for the OpenAI wire's provider of the same name.
    fake.ask(&with(
        anthropic(&fake, "prod-claude-2"),
        None,
        Some(0.2),
        json!({}),
    ))
    .await?;
    assert_eq!(fake.body(4)["temperature"], 0.2);
    let compatible = fake.provider(LlmType::OpenAICompatible, "", GATEWAY_MODEL);
    fake.reply(StatusCode::OK, &openai_ok());
    fake.ask(&with(compatible, None, Some(0.2), json!({})))
        .await?;
    assert_eq!(fake.body(5)["temperature"], 0.2);
    Ok(())
}

#[tokio::test]
async fn anthropic_refusals_in_a_gateways_words_and_ones_that_end() -> TestResult {
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &json!({"error_code": "BAD_REQUEST", "message": "Model us.anthropic.claude-opus-4-7 does not support the temperature parameter."}),
    );
    fake.reply(StatusCode::OK, &anthropic_ok());
    fake.ask(&with(
        anthropic(&fake, GATEWAY_MODEL),
        None,
        Some(0.2),
        json!({}),
    ))
    .await?;
    assert_eq!(fake.body(1).get("temperature"), None);

    // An endpoint that names again what the request no longer sends is answered with its words.
    let fake = Fake::start().await?;
    fake.always(
        StatusCode::BAD_REQUEST,
        &anthropic_error(TEMPERATURE_DEPRECATED),
    );
    let failed = fake
        .ask(&with(
            anthropic(&fake, GATEWAY_MODEL),
            None,
            Some(0.2),
            json!({}),
        ))
        .await;
    assert_eq!(fake.sent().len(), 2);
    assert!(
        message_of(&failed).contains(TEMPERATURE_DEPRECATED),
        "{failed:?}"
    );

    // A request that still fails after the drop is not remembered.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &anthropic_error(TEMPERATURE_DEPRECATED),
    );
    fake.reply(
        StatusCode::from_u16(529)?,
        &json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}),
    );
    fake.always(StatusCode::OK, &anthropic_ok());
    let ask = with(anthropic(&fake, GATEWAY_MODEL), None, Some(0.2), json!({}));
    assert_eq!(status_of(&fake.ask(&ask).await), Some(529));
    fake.ask(&ask).await?;
    assert_eq!(fake.body(2)["temperature"], 0.2);
    Ok(())
}

#[tokio::test]
async fn anthropic_refusals_of_something_else_are_the_answer() -> TestResult {
    for (status, words) in [
        (401, "invalid x-api-key"),
        (404, "model: claude-sonnet-9-9"),
        (400, "temperature: Input should be less than or equal to 1"),
        (
            400,
            "`temperature` and `top_p` cannot both be specified for this model. Please use only one.",
        ),
        (
            400,
            r#"tool_choice: type "tool" and "any" are not supported for this model."#,
        ),
        (400, "prompt is too long: 250000 tokens > 200000 maximum"),
        // A refusal of a parameter the request did not carry.
        (400, "`top_k` is deprecated for this model."),
    ] {
        let fake = Fake::start().await?;
        fake.always(StatusCode::from_u16(status)?, &anthropic_error(words));
        let failed = fake
            .ask(&with(anthropic(&fake, GATEWAY_MODEL), None, Some(0.2), json!({})))
            .await;
        assert_eq!(fake.sent().len(), 1, "{words}");
        let message = message_of(&failed);
        assert!(message.starts_with("Anthropic API error"), "{message}");
        let quoted = serde_json::to_string(words)?;
        assert!(
            message.contains(quoted.trim_start_matches('"').trim_end_matches('"')),
            "{message}"
        );
    }
    let fake = Fake::start().await?;
    fake.always(
        StatusCode::BAD_REQUEST,
        &anthropic_error(
            r#""thinking.type.disabled" is not supported for this model. Use "thinking.type.adaptive" and "output_config.effort" to control thinking behavior."#,
        ),
    );
    let thinking_off = with(
        anthropic(&fake, GATEWAY_MODEL),
        None,
        None,
        json!({"thinking": {"type": "disabled"}}),
    );
    assert_eq!(status_of(&fake.ask(&thinking_off).await), Some(400));
    assert_eq!(fake.sent().len(), 1);
    Ok(())
}

/// Where the `cache_control` markers of an Anthropic request are: `system[0]`, `tools[2]`,
/// `messages[1].content[0]`, or `cache_control` at the top.
fn markers(body: &Value) -> Vec<String> {
    let mut found = Vec::new();
    if body.get("cache_control").is_some() {
        found.push("cache_control".to_string());
    }
    let marked = |blocks: Option<&Value>| -> Vec<usize> {
        blocks
            .and_then(Value::as_array)
            .map(|blocks| {
                blocks
                    .iter()
                    .enumerate()
                    .filter(|(_, block)| block.get("cache_control").is_some())
                    .map(|(at, _)| at)
                    .collect()
            })
            .unwrap_or_default()
    };
    for key in ["system", "tools"] {
        found.extend(
            marked(body.get(key))
                .into_iter()
                .map(|at| format!("{key}[{at}]")),
        );
    }
    let messages = body.get("messages").and_then(Value::as_array);
    for (at, message) in messages.into_iter().flatten().enumerate() {
        found.extend(
            marked(message.get("content"))
                .into_iter()
                .map(|block| format!("messages[{at}].content[{block}]")),
        );
    }
    found
}

fn in_conversation(markers: &[String]) -> usize {
    markers
        .iter()
        .filter(|marker| marker.starts_with("messages"))
        .count()
}

/// An investigation's call: three tools, and a round of them already asked and answered.
fn investigation(provider: LLMProviderConfig) -> LLMCompletionRequest {
    let tool = |name: &str| LLMToolDefinition {
        name: name.to_string(),
        description: name.to_string(),
        input_schema: json!({"type": "object", "properties": {}}),
    };
    LLMCompletionRequest {
        project_id: None,
        messages: vec![
            LLMMessage::system("You investigate incidents."),
            LLMMessage::user("Why is checkout slow?"),
            LLMMessage::assistant(
                "Looking at the metrics.",
                Some(vec![LLMToolCall {
                    id: "tu_1".to_string(),
                    name: "query_metrics".to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                }]),
            ),
            LLMMessage::tool("tu_1", "cpu=95%"),
        ],
        tools: Some(vec![
            tool("query_logs"),
            tool("query_traces"),
            tool("query_metrics"),
        ]),
        ..request(provider)
    }
}

#[tokio::test]
async fn anthropic_markers_refused_step_down_and_are_remembered() -> TestResult {
    let refused_in_message = "messages.2.content.0.cache_control: Extra inputs are not permitted";
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &anthropic_error(refused_in_message),
    );
    fake.reply(
        StatusCode::BAD_REQUEST,
        &anthropic_error("system.0.cache_control: Extra inputs are not permitted"),
    );
    fake.always(StatusCode::OK, &anthropic_ok());
    let ask = investigation(anthropic(&fake, "claude-sonnet-5-5"));
    assert_eq!(fake.ask(&ask).await?, "OK");
    assert_eq!(fake.sent().len(), 3);
    assert!(in_conversation(&markers(&fake.body(0))) > 0);
    // The markers on the system prompt and the tools only, then none, the rest as it was.
    assert_eq!(markers(&fake.body(1)), vec!["system[0]", "tools[2]"]);
    assert_eq!(markers(&fake.body(2)), Vec::<String>::new());
    assert_eq!(
        fake.body(2)["system"],
        json!([{"type": "text", "text": "You investigate incidents."}])
    );
    assert_eq!(fake.body(2)["tools"].as_array().map(Vec::len), Some(3));
    // Remembered for the endpoint and model: none from the start.
    fake.ask(&ask).await?;
    assert_eq!(fake.sent().len(), 4);
    assert_eq!(markers(&fake.body(3)), Vec::<String>::new());
    // Another model on the same endpoint is asked afresh.
    fake.ask(&investigation(anthropic(&fake, "claude-opus-5-5")))
        .await?;
    assert!(in_conversation(&markers(&fake.body(4))) > 0);

    // A FastAPI gateway's 422 says the same in its own shape.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::UNPROCESSABLE_ENTITY,
        &json!({"detail": [{"type": "extra_forbidden", "loc": ["body", "messages", 2, "content", 0, "cache_control"], "msg": "Extra inputs are not permitted", "input": {"type": "ephemeral"}}]}),
    );
    fake.reply(StatusCode::OK, &anthropic_ok());
    fake.ask(&investigation(anthropic(&fake, "claude-sonnet-5-5")))
        .await?;
    assert_eq!(markers(&fake.body(1)), vec!["system[0]", "tools[2]"]);

    // A call without tools, refused, goes straight to none.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &anthropic_error("system.0.cache_control: Extra inputs are not permitted"),
    );
    fake.reply(StatusCode::OK, &anthropic_ok());
    fake.ask(&request(anthropic(&fake, "claude-sonnet-5-5")))
        .await?;
    assert_eq!(markers(&fake.body(0)), vec!["system[0]"]);
    assert_eq!(markers(&fake.body(1)), Vec::<String>::new());

    // An operator's own top-level marker goes too.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &anthropic_error("cache_control: Extra inputs are not permitted"),
    );
    fake.reply(StatusCode::OK, &anthropic_ok());
    let operator = LLMCompletionRequest {
        project_id: None,
        additional_params: json!({"cache_control": {"type": "ephemeral"}})
            .as_object()
            .cloned(),
        ..investigation(anthropic(&fake, "claude-sonnet-5-5"))
    };
    fake.ask(&operator).await?;
    assert!(markers(&fake.body(0)).contains(&"cache_control".to_string()));
    assert_eq!(markers(&fake.body(1)), Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn anthropic_errors_that_refuse_no_marker_sent_are_the_answer() -> TestResult {
    for (status, words) in [
        (
            400,
            "A maximum of 4 blocks with cache_control may be provided. Found 5.",
        ),
        (
            400,
            "messages.0.content.0.text: cache_control cannot be set for empty text blocks",
        ),
        (400, "max_tokens: Field required"),
        (400, "stop_sequences: Extra inputs are not permitted"),
        (429, "cache_control is not supported right now"),
        (500, "cache_control is not supported right now"),
        (529, "cache_control is not supported right now"),
    ] {
        let fake = Fake::start().await?;
        fake.always(StatusCode::from_u16(status)?, &anthropic_error(words));
        let failed = fake
            .ask(&investigation(anthropic(&fake, "claude-sonnet-5-5")))
            .await;
        assert_eq!(status_of(&failed), Some(status), "{words}");
        assert_eq!(fake.sent().len(), 1, "{words}");
    }

    // Markers already all left out have nothing left to step down from.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::BAD_REQUEST,
        &anthropic_error("system.0.cache_control: Extra inputs are not permitted"),
    );
    fake.always(
        StatusCode::BAD_REQUEST,
        &anthropic_error("cache_control: Extra inputs are not permitted"),
    );
    let failed = fake
        .ask(&request(anthropic(&fake, "claude-sonnet-5-5")))
        .await;
    assert_eq!(status_of(&failed), Some(400));
    assert_eq!(fake.sent().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_model_that_turns_out_to_think_is_given_room_from_then_on() -> TestResult {
    // On the Anthropic wire, a reply with a thinking block in it.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::OK,
        &json!({
            "content": [
                {"type": "thinking", "thinking": "", "signature": "sig"},
                {"type": "text", "text": "INCONCLUSIVE"}
            ],
            "stop_reason": "end_turn"
        }),
    );
    fake.always(StatusCode::OK, &anthropic_ok());
    let ask = with(anthropic(&fake, GATEWAY_MODEL), Some(20), None, json!({}));
    fake.ask(&ask).await?;
    fake.ask(&ask).await?;
    assert_eq!(fake.body(0)["max_tokens"], 20);
    assert_eq!(fake.body(1)["max_tokens"], 20 + THINKING_ROOM_TOKENS);

    // One whose replies carry no thinking is not given it.
    let fake = Fake::start().await?;
    fake.always(StatusCode::OK, &anthropic_ok());
    let ask = with(anthropic(&fake, GATEWAY_MODEL), Some(20), None, json!({}));
    fake.ask(&ask).await?;
    fake.ask(&ask).await?;
    assert_eq!(fake.body(1)["max_tokens"], 20);

    // On the OpenAI wire, a reply with its reasoning apart.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::OK,
        &json!({"choices": [{"message": {"content": "OK", "reasoning_content": "hmm"}, "finish_reason": "stop"}]}),
    );
    fake.always(StatusCode::OK, &openai_ok());
    let compatible = fake.provider(LlmType::OpenAICompatible, "/v1", "local-model");
    let ask = with(compatible, Some(20), None, json!({}));
    fake.ask(&ask).await?;
    fake.ask(&ask).await?;
    assert_eq!(fake.body(0)["max_tokens"], 20);
    assert_eq!(fake.body(1)["max_tokens"], 20 + THINKING_ROOM_TOKENS);
    // Known to think already: nothing more to remember.
    fake.reply(
        StatusCode::OK,
        &json!({"choices": [{"message": {"content": "<think>hmm</think>OK"}, "finish_reason": "stop"}]}),
    );
    fake.ask(&ask).await?;
    assert_eq!(fake.body(2)["max_tokens"], 20 + THINKING_ROOM_TOKENS);

    // On Ollama's, its message's thinking.
    let fake = Fake::start().await?;
    fake.reply(
        StatusCode::OK,
        &json!({"message": {"role": "assistant", "thinking": "hmm", "content": "OK"}, "done_reason": "stop"}),
    );
    fake.always(
        StatusCode::OK,
        &json!({"message": {"role": "assistant", "content": "OK"}, "done_reason": "stop"}),
    );
    let ollama = fake.provider(LlmType::Ollama, "", "qwen3:8b");
    let ask = with(ollama, Some(20), None, json!({}));
    fake.ask(&ask).await?;
    fake.ask(&ask).await?;
    assert_eq!(fake.body(0)["options"]["num_predict"], 20);
    assert_eq!(
        fake.body(1)["options"]["num_predict"],
        20 + THINKING_ROOM_TOKENS
    );
    Ok(())
}

#[test]
fn the_rules_read_what_the_refused_request_sent() {
    let adaptation = RequestAdaptation::default();
    let sent = json!({"temperature": 0.7, "top_p": null});
    // A field sent as null was sent.
    let words = br#"{"error": {"message": "top_p is not supported"}}"#;
    let next = request_adaptation_for_error(
        400,
        words,
        &adaptation,
        AttemptedTokenLimitParams::default(),
        &sent,
    );
    assert!(next.is_some_and(|next| next.unsupported_params.contains("top_p")));
    // What was already left out is not left out again.
    let left_out = RequestAdaptation {
        unsupported_params: ["top_p".to_string()].into(),
        ..RequestAdaptation::default()
    };
    assert_eq!(
        request_adaptation_for_error(
            400,
            words,
            &left_out,
            AttemptedTokenLimitParams::default(),
            &sent
        ),
        None
    );
    assert_eq!(
        request_adaptation_for_error(
            400,
            parameter_unsupported("top_p").to_string().as_bytes(),
            &left_out,
            AttemptedTokenLimitParams::default(),
            &sent
        ),
        None
    );
    // A body sent with a cap records the spelling it sent.
    let mut attempted = AttemptedTokenLimitParams::default();
    attempted.record(&json!({"max_tokens": 1}));
    assert!(attempted.max_tokens && !attempted.max_completion_tokens);
    attempted.record(&json!({"max_completion_tokens": 1, "max_tokens": 1}));
    assert!(attempted.max_completion_tokens);
    let mut nothing = AttemptedTokenLimitParams::default();
    nothing.record(&json!({}));
    assert_eq!(nothing, AttemptedTokenLimitParams::default());
    // An Anthropic refusal of markers no request carried changes nothing.
    assert_eq!(
        anthropic_adaptation_for_error(
            400,
            anthropic_error("cache_control: Extra inputs are not permitted")
                .to_string()
                .as_bytes(),
            &RequestAdaptation::default(),
            &json!({"messages": [{"role": "user", "content": "hi"}], "system": "plain"}),
        ),
        None
    );
}
