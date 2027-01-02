//! What the server learns of a provider's endpoint from one project's calls shapes that project's
//! own, and no other's, on the same endpoint and model (`LLMService.requestAdaptationCache`).

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use axum::extract::{Json, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::service::{AiLogRequest, AiService, ProjectLlm};
use ou_ai::store::memory::InMemoryProject;
use ou_ai::store::LlmProviderRecord;
use ou_ai::usage::AiUsage;
use ou_ai::{LLMClient, LLMMessage, StaticDnsLookup, THINKING_ROOM_TOKENS};
use ou_http_kit::AllowlistEntry;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::common::{provider, Stores, TestResult, OTHER_PROJECT, PROJECT};

const HOST: &str = "llm.example.com";

/// What the model is asked.
type Asked = Arc<Mutex<Vec<Value>>>;

/// A model that takes no temperature and thinks, where a prompt asks it to think.
async fn answer(State(asked): State<Asked>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    asked.lock().push(body.clone());
    let thinks = body["messages"][0]["content"] == "Think.";
    if thinks && body.get("temperature").is_some() {
        let message = "Unsupported parameter: 'temperature' is not supported with this model.";
        let error = json!({
            "message": message, "param": "temperature", "code": "unsupported_parameter"
        });
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": error })));
    }
    let mut message = json!({ "content": "Done." });
    if thinks {
        message["reasoning_content"] = json!("Hm.");
    }
    let choice = json!({ "message": message, "finish_reason": "stop" });
    (StatusCode::OK, Json(json!({ "choices": [choice] })))
}

/// One server, whose projects have their calls sent by the one client it has.
async fn service_with(
    stores: &Stores,
    providers: impl Fn(String) -> Vec<LlmProviderRecord>,
) -> Result<(AiService, Asked), Box<dyn std::error::Error>> {
    let asked = Asked::default();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{HOST}:{}/v1", listener.local_addr()?.port());
    let app = Router::new()
        .route("/v1/chat/completions", post(answer))
        .with_state(Arc::clone(&asked));
    tokio::spawn(async move { axum::serve(listener, app).await });
    for project in [PROJECT, OTHER_PROJECT] {
        stores
            .add_project(project, &InMemoryProject::default())
            .await?;
    }
    for provider in providers(base_url) {
        stores.add_provider(&provider).await?;
    }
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
    Ok((service, asked))
}

/// The calls that `project` has answered when it asks `prompt`: the temperature and the limit of
/// the answer each was sent with.
async fn sent_by(
    (service, asked): &(AiService, Asked),
    project: Uuid,
    prompt: &str,
) -> Result<Vec<(Option<f64>, Option<u64>)>, Box<dyn std::error::Error>> {
    asked.lock().clear();
    let mut request = AiLogRequest::new(project, "AI Chat", vec![LLMMessage::user(prompt)]);
    request.temperature = Some(0.2);
    request.max_tokens = Some(500);
    service.execute_with_logging(request).await?;
    let asked = asked.lock();
    let sent = asked.iter().map(|body| {
        let limit = body.get("max_tokens").and_then(Value::as_u64);
        (body.get("temperature").and_then(Value::as_f64), limit)
    });
    Ok(sent.collect())
}

#[tokio::test]
async fn what_one_project_teaches_of_an_endpoint_changes_no_other_projects_calls() -> TestResult {
    let own = |project: Uuid, base_url: &str| LlmProviderRecord {
        llm_type: Some("OpenAICompatible".to_string()),
        api_key: Some(format!("key-of-{project}")),
        base_url: Some(base_url.to_string()),
        is_default: true,
        ..provider("Own model", Some(project))
    };
    let stores = Stores::memory();
    let of_projects = service_with(&stores, |base_url| {
        vec![own(PROJECT, &base_url), own(OTHER_PROJECT, &base_url)]
    })
    .await?;
    let stores = Stores::memory();
    let of_the_server = service_with(&stores, |base_url| {
        vec![LlmProviderRecord {
            is_global_llm: true,
            project_id: None,
            ..own(PROJECT, &base_url)
        }]
    })
    .await?;

    let room_to_think = Some(500 + u64::from(THINKING_ROOM_TOKENS));
    for service in [of_projects, of_the_server] {
        let first = sent_by(&service, PROJECT, "Think.").await?;
        assert_eq!(first, [(Some(0.2), Some(500)), (None, Some(500))]);
        // The project's own next call starts from what its last one taught.
        let next = sent_by(&service, PROJECT, "Think.").await?;
        assert_eq!(next, [(None, room_to_think)]);

        let of_another = sent_by(&service, OTHER_PROJECT, "Hello.").await?;
        assert_eq!(of_another, [(Some(0.2), Some(500))]);
        // Which teaches the first project nothing either.
        let after = sent_by(&service, PROJECT, "Hello.").await?;
        assert_eq!(after, [(None, room_to_think)]);
    }
    Ok(())
}
