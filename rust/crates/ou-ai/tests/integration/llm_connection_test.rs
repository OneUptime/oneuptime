//! "Test connection" of an AI provider account (`POST /llm-observability-connection/test`,
//! Node's `OpenAIConnector.testConnection` and `AnthropicConnector.testConnection`) against a
//! fake provider API: the requests each makes - key, version, window, grouping, pages - and the
//! answer the dashboard reads (`LlmConnectionTestResult`), first of the connectors, then of the
//! route over PostgreSQL with the bodies the Connect page sends (`LlmConnectApi.ts`). Then the
//! reads (`LlmConnectionPullRunner`, `LlmProviderUsageWriter`, `LlmConnectionScheduler`): an
//! account's usage kept as daily metrics in ClickHouse, exactly, read again without writing it
//! twice, a failed read recorded in the provider's words, and "Read now" and the schedule
//! queueing one read per connection.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{DateTime, Utc};
use http_body_util::BodyExt as _;
use ou_ai::llm_connections::read::{
    enqueue_due_reads, read_connection, ReadStatus, ReadStores, LLM_CONNECTION_PULL_JOB,
};
use ou_ai::llm_connections::test_results::TestStatus;
use ou_ai::llm_connections::writer::{
    LLM_PROVIDER_COST_METRIC_NAME, LLM_PROVIDER_REQUESTS_METRIC_NAME,
    LLM_PROVIDER_TOKENS_METRIC_NAME,
};
use ou_ai::llm_connections::{merge_secrets, test_connection, validate_settings, TestedProvider};
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::{
    build_app_pipelines_router, AIBillingService, AiState, AlwaysSucceedCharger,
    LLMCompletionRequest, LLMCompletionResponse, LLMProviderConfig, LlmCompletionBackend, LlmError,
    LlmType,
};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_security_connectors::testing::{answer, field_of, path_of, query_of, FakeApi};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-18T05:00:00Z")
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn an_openai_admin_key_reads_a_week_of_usage_and_cost() -> Result<(), String> {
    let api = FakeApi::new(|request, before| {
        let page = query_of(request, "page").unwrap_or_default();
        Ok(match path_of(request).as_str() {
            "/v1/organization/usage/completions" if page.is_empty() => answer(
                200,
                &json!({
                    "data": [{ "start_time": 1_797_465_600, "results": [
                        { "model": "gpt-4o", "project_id": "proj_1", "api_key_id": "key_1",
                          "user_id": "user_1", "input_tokens": 1000, "output_tokens": 200,
                          "num_model_requests": 3 }
                    ]}],
                    "has_more": true,
                    "next_page": "page_2"
                }),
            ),
            "/v1/organization/usage/completions" => answer(
                200,
                &json!({
                    "data": [{ "start_time": 1_797_552_000, "results": [
                        { "model": "gpt-4o-mini", "project_id": "proj_1", "api_key_id": "key_2",
                          "user_id": "user_2", "input_tokens": 10, "output_tokens": 5,
                          "num_model_requests": 1 }
                    ]}],
                    "has_more": false
                }),
            ),
            "/v1/organization/costs" => answer(
                200,
                &json!({
                    "data": [{ "start_time": 1_797_465_600, "results": [
                        { "project_id": "proj_1", "line_item": "gpt-4o, output",
                          "amount": { "value": 1.5, "currency": "usd" } }
                    ]}],
                    "has_more": false
                }),
            ),
            other => answer(404, &json!({ "error": format!("{other} after {before}") })),
        })
    });
    let settings = validate_settings(
        TestedProvider::OpenAi,
        Map::new(),
        object(json!({ "adminKey": "sk-admin-0123456789abcdefghij" })),
        true,
    )?;
    let result = test_connection(&settings, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Pass, "{result:?}");
    let counts = result.counts.clone().unwrap_or_default();
    assert_eq!(counts.days, 7);
    assert_eq!(counts.models, Some(2));
    assert_eq!(counts.people, Some(2));
    assert_eq!(counts.api_keys, Some(2));
    assert_eq!(counts.projects, Some(1));
    assert_eq!(counts.input_tokens, Some(1010.0));
    assert_eq!(counts.requests, Some(4.0));
    assert_eq!(counts.cost_usd, Some(1.5));

    let requests = api.requests();
    assert_eq!(requests.len(), 3);
    let first = &requests[0];
    assert_eq!(
        first.header_value("Authorization"),
        Some("Bearer sk-admin-0123456789abcdefghij")
    );
    // The last 7 UTC days, today included: start inclusive, end exclusive.
    assert_eq!(query_of(first, "start_time").as_deref(), Some("1797033600"));
    assert_eq!(query_of(first, "end_time").as_deref(), Some("1797638400"));
    assert_eq!(query_of(first, "bucket_width").as_deref(), Some("1d"));
    assert_eq!(query_of(&requests[1], "page").as_deref(), Some("page_2"));
    assert_eq!(path_of(&requests[2]), "/v1/organization/costs");
    Ok(())
}

#[tokio::test]
async fn an_anthropic_admin_key_with_no_usage_is_a_warning() -> Result<(), String> {
    let api = FakeApi::new(|_, _| Ok(answer(200, &json!({ "data": [], "has_more": false }))));
    let settings = validate_settings(
        TestedProvider::Anthropic,
        Map::new(),
        object(json!({ "adminKey": "sk-ant-admin01-0123456789abcdefghij" })),
        true,
    )?;
    let result = test_connection(&settings, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Warn);
    assert_eq!(
        result.message,
        "Connected, but there is no usage in the last 7 days. Usage will show up as soon as there is some."
    );
    let requests = api.requests();
    assert_eq!(
        requests.iter().map(path_of).collect::<Vec<_>>(),
        vec![
            "/v1/organizations/usage_report/messages".to_string(),
            "/v1/organizations/cost_report".to_string()
        ]
    );
    assert_eq!(
        requests[0].header_value("x-api-key"),
        Some("sk-ant-admin01-0123456789abcdefghij")
    );
    assert_eq!(
        requests[0].header_value("anthropic-version"),
        Some("2023-06-01")
    );
    assert_eq!(
        query_of(&requests[0], "starting_at").as_deref(),
        Some("2026-12-12T00:00:00.000Z")
    );
    Ok(())
}

const AZURE_TENANT: &str = "72f988bf-86f1-41af-91ab-2d7cd011db47";
const AZURE_CLIENT: &str = "11111111-2222-3333-4444-555555555555";
const AZURE_SUBSCRIPTION: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const AZURE_SECRET: &str = "azure-client-secret~0123456789";
const AZURE_TOKEN: &str = "azure-access-token-0123456789";
const AZURE_OPENAI: &str = "/subscriptions/aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee/resourceGroups/ai/providers/Microsoft.CognitiveServices/accounts/eastus-ai";
const AZURE_LEGACY: &str = "/subscriptions/aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee/resourceGroups/ai/providers/Microsoft.CognitiveServices/accounts/legacy";

fn azure_config() -> Value {
    json!({
        "tenantId": AZURE_TENANT,
        "clientId": AZURE_CLIENT,
        "subscriptionId": AZURE_SUBSCRIPTION,
        "cloud": "public"
    })
}

fn metric(name: &str, dimensions: Value, day: &str, total: f64) -> Value {
    json!({
        "name": { "value": name },
        "timeseries": [{ "metadatavalues": dimensions, "data": [{ "timeStamp": day, "total": total }] }]
    })
}

/// A subscription with an Azure OpenAI resource on the per-model metrics, an older one on the
/// per-deployment metrics, and a resource that serves no model. `accounts` says which
/// resources the app registration sees; a secret other than [`AZURE_SECRET`] is refused.
fn azure_subscription(day: String, accounts: bool) -> Arc<FakeApi> {
    FakeApi::new(move |request, _| {
        let path = path_of(request);
        if path == format!("/{AZURE_TENANT}/oauth2/v2.0/token") {
            if field_of(request, "client_secret").as_deref() != Some(AZURE_SECRET) {
                return Ok(answer(
                    401,
                    &json!({ "error": "invalid_client", "error_description": format!("AADSTS7000215: Invalid client secret provided: {}", field_of(request, "client_secret").unwrap_or_default()) }),
                ));
            }
            return Ok(answer(
                200,
                &json!({ "token_type": "Bearer", "expires_in": 3599, "access_token": AZURE_TOKEN }),
            ));
        }
        if request.header_value("Authorization") != Some(format!("Bearer {AZURE_TOKEN}").as_str()) {
            return Ok(answer(
                401,
                &json!({ "error": { "code": "InvalidAuthenticationToken" } }),
            ));
        }
        let metrics = query_of(request, "metricnames").unwrap_or_default();
        let model = json!([
            { "name": { "value": "ModelDeploymentName" }, "value": "chat-prod" },
            { "name": { "value": "ModelName" }, "value": "gpt-4o" }
        ]);
        let deployment = json!([{ "name": { "value": "ModelDeploymentName" }, "value": "chat" }]);
        Ok(match path.as_str() {
            p if p == format!("/subscriptions/{AZURE_SUBSCRIPTION}/providers/Microsoft.CognitiveServices/accounts") => answer(
                200,
                &if accounts {
                    json!({
                        "value": [
                            { "id": AZURE_OPENAI, "name": "eastus-ai", "kind": "OpenAI", "location": "eastus" },
                            { "id": AZURE_LEGACY, "name": "legacy", "kind": "AIServices", "location": "westus" },
                            { "id": "/subscriptions/x/speech", "name": "speech", "kind": "SpeechServices" }
                        ],
                        "nextLink": "https://elsewhere.example/next"
                    })
                } else {
                    json!({ "value": [] })
                },
            ),
            p if p == format!("{AZURE_OPENAI}/providers/Microsoft.Insights/metrics") => answer(
                200,
                &json!({ "value": [
                    metric("InputTokens", model.clone(), &day, 1_000_000.0),
                    metric("OutputTokens", model.clone(), &day, 100_000.0),
                    metric("ModelRequests", model, &day, 40.0)
                ]}),
            ),
            p if p == format!("{AZURE_LEGACY}/providers/Microsoft.Insights/metrics") => {
                if metrics.starts_with("InputTokens") {
                    answer(200, &json!({ "value": [] }))
                } else {
                    answer(
                        200,
                        &json!({ "value": [
                            metric("ProcessedPromptTokens", deployment.clone(), &day, 2_000.0),
                            metric("GeneratedTokens", deployment.clone(), &day, 500.0),
                            metric("AzureOpenAIRequests", deployment, &day, 4.0)
                        ]}),
                    )
                }
            }
            p if p == format!("{AZURE_LEGACY}/deployments") => answer(
                200,
                &json!({ "value": [{ "name": "chat", "properties": { "model": { "name": "gpt-4o-mini" } } }] }),
            ),
            other => answer(404, &json!({ "error": format!("no {other}") })),
        })
    })
}

#[tokio::test]
async fn an_azure_subscription_is_tested_as_its_app_registration() -> Result<(), String> {
    let api = azure_subscription("2026-12-17T00:00:00Z".to_string(), true);
    let settings = validate_settings(
        TestedProvider::AzureOpenAi,
        object(azure_config()),
        object(json!({ "clientSecret": AZURE_SECRET })),
        true,
    )?;
    let result = test_connection(&settings, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Pass, "{result:?}");
    let counts = result.counts.clone().unwrap_or_default();
    // Both resources that serve models, the older one's deployment named by its model.
    assert_eq!(counts.resources, Some(2));
    assert_eq!(
        (
            counts.models,
            counts.projects,
            counts.people,
            counts.api_keys
        ),
        (Some(2), Some(2), Some(0), Some(0))
    );
    assert_eq!(counts.input_tokens, Some(1_002_000.0));
    assert_eq!(counts.output_tokens, Some(100_500.0));
    assert_eq!(counts.requests, Some(44.0));
    // Azure Monitor names no cost: a test says none.
    assert_eq!(counts.cost_usd, Some(0.0));
    let answered = serde_json::to_value(&result).map_err(|error| error.to_string())?;
    assert_eq!(answered["counts"]["resources"], json!(2));

    let requests = api.requests();
    let paths: Vec<String> = requests.iter().map(path_of).collect();
    // One sign-in for every read; the link to another host is not followed.
    assert_eq!(
        paths,
        vec![
            format!("/{AZURE_TENANT}/oauth2/v2.0/token"),
            format!("/subscriptions/{AZURE_SUBSCRIPTION}/providers/Microsoft.CognitiveServices/accounts"),
            format!("{AZURE_OPENAI}/providers/Microsoft.Insights/metrics"),
            format!("{AZURE_LEGACY}/providers/Microsoft.Insights/metrics"),
            format!("{AZURE_LEGACY}/providers/Microsoft.Insights/metrics"),
            format!("{AZURE_LEGACY}/deployments"),
        ]
    );
    let sign_in = &requests[0];
    assert!(
        sign_in
            .url
            .starts_with("https://login.microsoftonline.com/"),
        "{}",
        sign_in.url
    );
    assert_eq!(
        field_of(sign_in, "grant_type").as_deref(),
        Some("client_credentials")
    );
    assert_eq!(
        field_of(sign_in, "client_id").as_deref(),
        Some(AZURE_CLIENT)
    );
    assert_eq!(
        field_of(sign_in, "scope").as_deref(),
        Some("https://management.azure.com/.default")
    );
    let metrics = &requests[2];
    assert!(
        metrics
            .url
            .starts_with("https://management.azure.com/subscriptions/"),
        "{}",
        metrics.url
    );
    assert_eq!(
        query_of(metrics, "api-version").as_deref(),
        Some("2023-10-01")
    );
    assert_eq!(query_of(metrics, "interval").as_deref(), Some("P1D"));
    assert_eq!(query_of(metrics, "aggregation").as_deref(), Some("Total"));
    assert_eq!(
        query_of(metrics, "$filter").as_deref(),
        Some("ModelDeploymentName eq '*' and ModelName eq '*'")
    );
    // The last 7 UTC days, today included.
    assert_eq!(
        query_of(metrics, "timespan").as_deref(),
        Some("2026-12-12T00:00:00.000Z/2026-12-19T00:00:00.000Z")
    );
    assert_eq!(
        query_of(&requests[4], "metricnames").as_deref(),
        Some("ProcessedPromptTokens,GeneratedTokens,AzureOpenAIRequests")
    );
    Ok(())
}

#[tokio::test]
async fn an_azure_test_says_which_credential_or_role_is_missing() -> Result<(), String> {
    let refused = validate_settings(
        TestedProvider::AzureOpenAi,
        object(azure_config()),
        object(json!({ "clientSecret": "not-the-secret-0123456789" })),
        true,
    )?;
    let api = azure_subscription("2026-12-17T00:00:00Z".to_string(), true);
    let result = test_connection(&refused, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Fail, "{result:?}");
    let answered = serde_json::to_value(&result).map_err(|error| error.to_string())?;
    assert_eq!(
        answered["failureKind"],
        json!("authentication"),
        "{answered}"
    );
    assert!(
        result.message.starts_with("Azure sign-in"),
        "{}",
        result.message
    );
    assert!(
        !result.message.contains("not-the-secret"),
        "{}",
        result.message
    );

    // Nothing to read is no quiet account: the role to give.
    let settings = validate_settings(
        TestedProvider::AzureOpenAi,
        object(azure_config()),
        object(json!({ "clientSecret": AZURE_SECRET })),
        true,
    )?;
    let empty = azure_subscription("2026-12-17T00:00:00Z".to_string(), false);
    let result = test_connection(&settings, empty.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Fail, "{result:?}");
    let answered = serde_json::to_value(&result).map_err(|error| error.to_string())?;
    assert_eq!(answered["failureKind"], json!("permission"), "{answered}");
    assert!(
        result
            .message
            .contains("Give the app registration the Monitoring Reader role"),
        "{}",
        result.message
    );

    // Settings Azure would refuse are refused before anyone is asked.
    let bad = validate_settings(
        TestedProvider::AzureOpenAi,
        object(
            json!({ "tenantId": "contoso", "clientId": AZURE_CLIENT, "subscriptionId": AZURE_SUBSCRIPTION, "cloud": "public" }),
        ),
        object(json!({ "clientSecret": AZURE_SECRET })),
        true,
    );
    assert_eq!(
        bad.err().as_deref(),
        Some("Directory (tenant) ID must be the tenant GUID or a verified domain such as contoso.onmicrosoft.com.")
    );
    let missing = validate_settings(
        TestedProvider::AzureOpenAi,
        object(azure_config()),
        Map::new(),
        true,
    );
    assert!(missing.is_err(), "{missing:?}");
    Ok(())
}

const VERTEX_ACCOUNT: &str = "reader@my-project-123456.iam.gserviceaccount.com";

/// A service account key of the test's own, made when it runs: no key is committed.
fn vertex_key() -> Result<String, String> {
    use aws_lc_rs::encoding::AsDer as _;
    use base64::Engine as _;
    let pair = aws_lc_rs::signature::RsaKeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
        .map_err(|error| error.to_string())?;
    let der: aws_lc_rs::encoding::Pkcs8V1Der<'_> =
        pair.as_der().map_err(|error| error.to_string())?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    Ok(json!({
        "type": "service_account",
        "client_email": VERTEX_ACCOUNT,
        "private_key": format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"),
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string())
}

/// Cloud Monitoring with a day of Gemini in us-central1, or a sign-in Google refuses.
fn vertex_project(refuse: bool) -> Arc<FakeApi> {
    FakeApi::new(move |request, _| {
        let path = path_of(request);
        if path == "/token" {
            if refuse {
                return Ok(answer(
                    400,
                    &json!({ "error": "invalid_grant", "error_description": "Invalid JWT Signature." }),
                ));
            }
            return Ok(answer(
                200,
                &json!({ "access_token": "vertex-token-0123456789", "expires_in": 3599, "token_type": "Bearer" }),
            ));
        }
        if request.header_value("Authorization") != Some("Bearer vertex-token-0123456789") {
            return Ok(answer(
                401,
                &json!({ "error": { "status": "UNAUTHENTICATED" } }),
            ));
        }
        let filter = query_of(request, "filter").unwrap_or_default();
        let resource =
            json!({ "labels": { "model_user_id": "gemini-2.5-flash", "location": "us-central1" } });
        let hour = |end: &str, value: &str| json!({ "interval": { "startTime": "", "endTime": end }, "value": { "int64Value": value } });
        Ok(match path.as_str() {
            "/v3/projects/my-project-123456/timeSeries" if filter.contains("token_count") => {
                answer(
                    200,
                    &json!({ "timeSeries": [
                        { "metric": { "labels": { "type": "input" } }, "resource": resource,
                          "points": [hour("2026-12-17T10:00:00Z", "4000"), hour("2026-12-17T11:00:00Z", "1000")] },
                        { "metric": { "labels": { "type": "output" } }, "resource": resource,
                          "points": [hour("2026-12-17T10:00:00Z", "800")] }
                    ]}),
                )
            }
            "/v3/projects/my-project-123456/timeSeries" => answer(
                200,
                &json!({ "timeSeries": [
                    { "metric": { "labels": {} }, "resource": resource,
                      "points": [hour("2026-12-17T10:00:00Z", "9")] }
                ]}),
            ),
            other => answer(404, &json!({ "error": format!("no {other}") })),
        })
    })
}

#[tokio::test]
async fn a_vertex_ai_project_is_tested_as_its_service_account() -> Result<(), String> {
    let key = vertex_key()?;
    let settings = validate_settings(
        TestedProvider::GoogleVertexAi,
        object(json!({ "projectId": "my-project-123456" })),
        object(json!({ "serviceAccountJson": key })),
        true,
    )?;
    let api = vertex_project(false);
    let result = test_connection(&settings, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Pass, "{result:?}");
    let counts = result.counts.clone().unwrap_or_default();
    assert_eq!(
        (
            counts.models,
            counts.projects,
            counts.people,
            counts.api_keys
        ),
        (Some(1), Some(1), Some(0), Some(0))
    );
    assert_eq!(counts.input_tokens, Some(5000.0));
    assert_eq!(counts.output_tokens, Some(800.0));
    assert_eq!(counts.requests, Some(9.0));
    assert_eq!(counts.resources, None);

    let requests = api.requests();
    assert_eq!(requests.len(), 3, "one sign-in for both reads");
    let sign_in = &requests[0];
    assert_eq!(sign_in.url, "https://oauth2.googleapis.com/token");
    assert_eq!(
        field_of(sign_in, "grant_type").as_deref(),
        Some("urn:ietf:params:oauth:grant-type:jwt-bearer")
    );
    let tokens = &requests[1];
    assert!(
        tokens.url.starts_with(
            "https://monitoring.googleapis.com/v3/projects/my-project-123456/timeSeries?"
        ),
        "{}",
        tokens.url
    );
    assert_eq!(
        query_of(tokens, "filter").as_deref(),
        Some("metric.type=\"aiplatform.googleapis.com/publisher/online_serving/token_count\"")
    );
    // The last 7 UTC days, up to the last whole hour.
    assert_eq!(
        query_of(tokens, "interval.startTime").as_deref(),
        Some("2026-12-12T00:00:00.000Z")
    );
    assert_eq!(
        query_of(tokens, "interval.endTime").as_deref(),
        Some("2026-12-18T05:00:00.000Z")
    );
    assert_eq!(
        query_of(tokens, "aggregation.alignmentPeriod").as_deref(),
        Some("3600s")
    );
    let grouped: Vec<String> = url::Url::parse(&tokens.url)
        .map(|url| {
            url.query_pairs()
                .filter(|(name, _)| name == "aggregation.groupByFields")
                .map(|(_, value)| value.into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        grouped,
        [
            "resource.label.model_user_id",
            "resource.label.location",
            "metric.label.type"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_vertex_ai_key_google_refuses_says_what_to_do() -> Result<(), String> {
    let key = vertex_key()?;
    let settings = validate_settings(
        TestedProvider::GoogleVertexAi,
        object(json!({ "projectId": "my-project-123456" })),
        object(json!({ "serviceAccountJson": key })),
        true,
    )?;
    let result = test_connection(&settings, vertex_project(true).as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Fail, "{result:?}");
    let answered = serde_json::to_value(&result).map_err(|error| error.to_string())?;
    assert_eq!(
        answered["failureKind"],
        json!("authentication"),
        "{answered}"
    );
    assert_eq!(
        result.message,
        format!("Google Cloud Monitoring refused the service account {VERTEX_ACCOUNT} (400, invalid_grant) while signing in: Invalid JWT Signature. The key may have been deleted or disabled, or may have expired: create a new key and save it again.")
    );
    assert!(!result.message.contains("PRIVATE KEY"));

    // Settings Google would refuse are refused before anyone is asked.
    for (config, secrets, said) in [
        (
            json!({ "projectId": "My Project" }),
            json!({ "serviceAccountJson": key }),
            "Project ID must be a Google Cloud project id: 6-30 lowercase letters, digits and hyphens, such as my-project-123456.",
        ),
        (
            json!({ "projectId": "my-project-123456" }),
            json!({ "serviceAccountJson": "not json" }),
            "Service account key (JSON) must be a JSON object.",
        ),
        (
            json!({ "projectId": "my-project-123456" }),
            json!({ "serviceAccountJson": "{}" }),
            "Service account JSON must contain client_email and private_key as strings.",
        ),
    ] {
        let refused = validate_settings(
            TestedProvider::GoogleVertexAi,
            object(config),
            object(secrets),
            true,
        );
        assert_eq!(refused.err().as_deref(), Some(said));
    }
    Ok(())
}

const BEDROCK_KEY_ID: &str = "AKIAIOSFODNN7EXAMPLE";
const BEDROCK_SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";

/// CloudWatch with Claude and Nova in us-east-1, none in us-west-2, and a key id it does not
/// know.
fn bedrock_account() -> Arc<FakeApi> {
    FakeApi::new(|request, _| {
        let authorization = request.header_value("Authorization").unwrap_or_default();
        if !authorization.contains(&format!("Credential={BEDROCK_KEY_ID}/")) {
            return Ok(answer(
                400,
                &json!({ "__type": "com.amazon.coral.service#UnrecognizedClientException", "message": "The security token included in the request is invalid." }),
            ));
        }
        let target = request.header_value("X-Amz-Target").unwrap_or_default();
        let is_east = request
            .url
            .starts_with("https://monitoring.us-east-1.amazonaws.com/");
        let body = ou_security_connectors::testing::json_of(request);
        Ok(match target {
            "GraniteServiceVersion20100801.ListMetrics" if is_east => answer(
                200,
                &json!({ "Metrics": [
                    { "Dimensions": [{ "Name": "ModelId", "Value": "anthropic.claude-sonnet-4" }] },
                    { "Dimensions": [{ "Name": "ModelId", "Value": "amazon.nova-pro-v1:0" }] },
                    { "Dimensions": [{ "Name": "ModelId", "Value": "anthropic.claude-sonnet-4" }, { "Name": "ContextWindow", "Value": "long" }] }
                ]}),
            ),
            "GraniteServiceVersion20100801.ListMetrics" => answer(200, &json!({ "Metrics": [] })),
            "GraniteServiceVersion20100801.GetMetricData" => {
                // Models sorted: amazon.nova-pro-v1:0 is q0, Claude q1.
                let day = 1_797_465_600;
                let results: Vec<Value> = read_queries(&body)
                    .into_iter()
                    .map(|id| {
                        let value = match id.as_str() {
                            "q1_0" => 1000.0,
                            "q1_1" => 200.0,
                            "q1_2" => 300.0,
                            "q1_4" => 7.0,
                            "q0_0" => 50.0,
                            "q0_4" => 2.0,
                            _ => 0.0,
                        };
                        json!({ "Id": id, "Timestamps": [day], "Values": [value] })
                    })
                    .collect();
                answer(200, &json!({ "MetricDataResults": results }))
            }
            other => answer(
                400,
                &json!({ "__type": format!("#UnknownOperation {other}") }),
            ),
        })
    })
}

fn read_queries(body: &Value) -> Vec<String> {
    body["MetricDataQueries"]
        .as_array()
        .map(|queries| {
            queries
                .iter()
                .filter_map(|query| query["Id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn an_amazon_bedrock_account_is_tested_with_its_access_key() -> Result<(), String> {
    let settings = validate_settings(
        TestedProvider::AwsBedrock,
        object(json!({ "accessKeyId": BEDROCK_KEY_ID, "regions": "us-east-1, us-west-2" })),
        object(json!({ "secretAccessKey": BEDROCK_SECRET })),
        true,
    )?;
    let api = bedrock_account();
    let result = test_connection(&settings, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Pass, "{result:?}");
    let counts = result.counts.clone().unwrap_or_default();
    // The two models of us-east-1; the long-context series is not read twice.
    assert_eq!((counts.models, counts.projects), (Some(2), Some(1)));
    // Claude's 1,000 input tokens and the 300 read from the cache, and Nova's 50.
    assert_eq!(counts.input_tokens, Some(1350.0));
    assert_eq!(counts.output_tokens, Some(200.0));
    assert_eq!(counts.requests, Some(9.0));

    let requests = api.requests();
    let targets: Vec<(String, String)> = requests
        .iter()
        .map(|request| {
            (
                request.url.clone(),
                request
                    .header_value("X-Amz-Target")
                    .unwrap_or_default()
                    .to_string(),
            )
        })
        .collect();
    assert_eq!(
        targets,
        vec![
            (
                "https://monitoring.us-east-1.amazonaws.com/".to_string(),
                "GraniteServiceVersion20100801.ListMetrics".to_string()
            ),
            (
                "https://monitoring.us-east-1.amazonaws.com/".to_string(),
                "GraniteServiceVersion20100801.GetMetricData".to_string()
            ),
            (
                "https://monitoring.us-west-2.amazonaws.com/".to_string(),
                "GraniteServiceVersion20100801.ListMetrics".to_string()
            ),
        ]
    );
    let data = &requests[1];
    assert!(
        data.header_value("Authorization").unwrap_or_default().starts_with(&format!(
            "AWS4-HMAC-SHA256 Credential={BEDROCK_KEY_ID}/20261218/us-east-1/monitoring/aws4_request"
        )),
        "{:?}",
        data.header_value("Authorization")
    );
    assert_eq!(
        data.header_value("Content-Type"),
        Some("application/x-amz-json-1.0")
    );
    let body = ou_security_connectors::testing::json_of(data);
    assert_eq!(read_queries(&body).len(), 10);
    // The last 7 UTC days, as epoch seconds, a day a sum.
    assert_eq!(body["StartTime"], json!(1_797_033_600));
    assert_eq!(body["EndTime"], json!(1_797_638_400));
    assert_eq!(
        body["MetricDataQueries"][0]["MetricStat"]["Period"],
        json!(86400)
    );
    assert_eq!(
        body["MetricDataQueries"][0]["MetricStat"]["Stat"],
        json!("Sum")
    );
    assert_eq!(
        body["MetricDataQueries"][0]["MetricStat"]["Metric"]["Dimensions"],
        json!([{ "Name": "ModelId", "Value": "amazon.nova-pro-v1:0" }])
    );
    Ok(())
}

#[tokio::test]
async fn an_amazon_bedrock_key_aws_refuses_is_an_authentication_failure() -> Result<(), String> {
    let settings = validate_settings(
        TestedProvider::AwsBedrock,
        object(json!({ "accessKeyId": "AKIAUNKNOWNKEY000000", "regions": "us-east-1" })),
        object(json!({ "secretAccessKey": BEDROCK_SECRET })),
        true,
    )?;
    let result = test_connection(&settings, bedrock_account().as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Fail, "{result:?}");
    let answered = serde_json::to_value(&result).map_err(|error| error.to_string())?;
    assert_eq!(
        answered["failureKind"],
        json!("authentication"),
        "{answered}"
    );
    assert!(
        result
            .message
            .starts_with("Amazon CloudWatch ListMetrics request failed with HTTP 400"),
        "{}",
        result.message
    );
    assert!(!result.message.contains(BEDROCK_SECRET));

    for (config, said) in [
        (
            json!({ "accessKeyId": BEDROCK_KEY_ID, "regions": " , " }),
            "Name at least one AWS Region, such as us-east-1.".to_string(),
        ),
        (
            json!({ "accessKeyId": BEDROCK_KEY_ID, "regions": "us-east-1, mars-north-1x" }),
            "Region must be an AWS Region code such as us-east-1, eu-central-1 or us-gov-west-1.".to_string(),
        ),
        (
            json!({ "accessKeyId": "short", "regions": "us-east-1" }),
            "Access key ID must be 16-128 letters or digits, such as the 20-character id that starts with AKIA (long-lived) or ASIA (temporary).".to_string(),
        ),
        (
            json!({ "accessKeyId": BEDROCK_KEY_ID, "regions": (1..=11).map(|n| format!("us-east-{n}")).collect::<Vec<_>>().join(",") }),
            "Name at most 10 AWS Regions in one connection.".to_string(),
        ),
    ] {
        let refused = validate_settings(
            TestedProvider::AwsBedrock,
            object(config),
            object(json!({ "secretAccessKey": BEDROCK_SECRET })),
            true,
        );
        assert_eq!(refused.err(), Some(said));
    }
    Ok(())
}

#[tokio::test]
async fn a_refused_key_fails_and_never_says_the_key() -> Result<(), String> {
    let api = FakeApi::new(|_, _| {
        Ok(answer(
            401,
            &json!({ "error": { "message": "Incorrect API key provided: sk-admin-0123456789abcdefghij" } }),
        ))
    });
    let settings = validate_settings(
        TestedProvider::OpenAi,
        Map::new(),
        object(json!({ "adminKey": "sk-admin-0123456789abcdefghij" })),
        true,
    )?;
    let result = test_connection(&settings, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Fail);
    let json = serde_json::to_value(&result).map_err(|error| error.to_string())?;
    assert_eq!(json["failureKind"], json!("authentication"));
    assert!(!json.to_string().contains("0123456789abcdefghij"), "{json}");
    Ok(())
}

#[test]
fn settings_are_checked_as_a_save_checks_them() {
    assert_eq!(
        validate_settings(
            TestedProvider::OpenAi,
            Map::new(),
            object(json!({ "adminKey": "sk-proj-abc" })),
            true
        )
        .err()
        .as_deref(),
        Some("This is a project API key. Reading usage and costs needs an OpenAI admin key, which starts with sk-admin-.")
    );
    assert!(validate_settings(TestedProvider::OpenAi, Map::new(), Map::new(), true).is_err());
    assert!(validate_settings(
        TestedProvider::Anthropic,
        object(json!({ "region": "eu" })),
        object(json!({ "adminKey": "sk-ant-admin01-abc" })),
        true
    )
    .is_err());
    // A credential left empty keeps the stored one; null takes it away.
    let stored = object(json!({ "adminKey": "sk-admin-stored" }));
    assert_eq!(
        merge_secrets(
            TestedProvider::OpenAi,
            &stored,
            &object(json!({ "adminKey": "" }))
        ),
        Ok(stored.clone())
    );
    assert_eq!(
        merge_secrets(
            TestedProvider::OpenAi,
            &stored,
            &object(json!({ "adminKey": null }))
        ),
        Ok(Map::new())
    );
    assert!(merge_secrets(
        TestedProvider::OpenAi,
        &stored,
        &object(json!({ "typo": null }))
    )
    .is_err());
}

// ---------------------------------------------------------------------------------------------
// The route, over PostgreSQL.
// ---------------------------------------------------------------------------------------------

type RouteResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "llm-connection-test-secret";
const OPENAI_KEY: &str = "sk-admin-route0123456789abcdefghij";
const REFUSED_KEY: &str = "sk-admin-refused0123456789abcdefgh";
const STORED_KEY: &str = "sk-ant-admin01-stored0123456789abcdefghij";
const NEW_KEY: &str = "sk-ant-admin01-typed0123456789abcdefghij";
const CLAUDE_COMPLIANCE_KEY: &str = "sk-ant-api01-compliance0123456789abcdefghij";

/// No model is asked by a connection test.
#[derive(Debug)]
struct NoModel;

#[async_trait]
impl LlmCompletionBackend for NoModel {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(LlmError::InvalidConfig(
            "a connection test asks no model".to_string(),
        ))
    }
}

struct Route {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    app: axum::Router,
    api: Arc<FakeApi>,
    project_a: Uuid,
    project_b: Uuid,
    owner_a: String,
    owner_b: String,
}

/// A provider that answers each report with one day of usage and its cost, and refuses
/// [`REFUSED_KEY`] as OpenAI refuses a key.
fn provider_api() -> Arc<FakeApi> {
    FakeApi::new(|request, _| {
        if request.header_value("Authorization") == Some(format!("Bearer {REFUSED_KEY}").as_str()) {
            return Ok(answer(
                401,
                &json!({ "error": { "message": format!("Incorrect API key provided: {REFUSED_KEY}") } }),
            ));
        }
        Ok(match path_of(request).as_str() {
            "/v1/organization/usage/completions" => answer(
                200,
                &json!({ "data": [{ "start_time": 1_797_465_600, "results": [
                    { "model": "gpt-4o", "project_id": "proj_1", "api_key_id": "key_1",
                      "user_id": "user_1", "input_tokens": 1000, "output_tokens": 200,
                      "num_model_requests": 3 }
                ]}], "has_more": false }),
            ),
            "/v1/organization/costs" => answer(
                200,
                &json!({ "data": [{ "start_time": 1_797_465_600, "results": [
                    { "project_id": "proj_1", "line_item": "gpt-4o, output",
                      "amount": { "value": 0.75, "currency": "usd" } }
                ]}], "has_more": false }),
            ),
            "/v1/organizations/usage_report/messages" => answer(
                200,
                &json!({ "data": [{ "starting_at": "2026-12-15T00:00:00Z", "results": [
                    { "model": "claude-opus-5-5", "workspace_id": null, "api_key_id": "apikey_1",
                      "account_id": "user_1", "uncached_input_tokens": 400,
                      "output_tokens": 100 }
                ]}], "has_more": false }),
            ),
            "/v1/organizations/cost_report" => answer(
                200,
                &json!({ "data": [{ "starting_at": "2026-12-15T00:00:00Z", "results": [
                    { "workspace_id": null, "cost_type": "tokens", "token_type": "output_tokens",
                      "model": "claude-opus-5-5", "amount": "250", "currency": "USD" }
                ]}], "has_more": false }),
            ),
            "/v1/compliance/apps/chats" => answer(
                200,
                &json!({ "data": [
                    { "id": "chat_1", "updated_at": "2026-12-17T10:00:00Z",
                      "user": { "id": "user_1", "email_address": "ada@example.com" } },
                    { "id": "chat_2", "updated_at": "2026-12-17T11:00:00Z",
                      "user": { "id": "user_2", "email_address": "grace@example.com" } },
                    { "id": "chat_3", "updated_at": "2026-12-17T12:00:00Z",
                      "user": { "id": "user_1", "email_address": "ada@example.com" } }
                ], "has_more": false }),
            ),
            other => answer(404, &json!({ "error": format!("no {other}") })),
        })
    })
}

fn member_of(resolver: &InMemoryAuthResolver, project: Uuid, permission: &str) -> String {
    let user_id = Uuid::new_v4().to_string();
    resolver.set_user_tenant_permissions(
        user_id.clone(),
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow(permission)],
        },
        vec![],
    );
    resolver
        .sign_user_jwt(&UserSessionClaims {
            user_id,
            session_id: Some(format!("sess-{project}-{permission}")),
            is_master_admin: false,
            exp: Some(Utc::now().timestamp() + 3600),
        })
        .unwrap_or_default()
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'Shop', $2, true)"#,
    )
    .bind(project_id)
    .bind(format!("llm-connection-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

/// The server's AI routes on a fresh database, LLM Observability on unless `server_products`
/// names what stays on (`SERVER_PRODUCTS`).
async fn route(server_products: Option<&str>) -> Result<Option<Route>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_a = seed_project(&pool).await?;
    let project_b = seed_project(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "llm-connection-encryption-secret".to_string(),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    ));
    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    for project in [project_a, project_b] {
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let owner_a = member_of(&resolver, project_a, "ProjectOwner");
    let owner_b = member_of(&resolver, project_b, "ProjectAdmin");
    let api = provider_api();
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let mut state = AiState::with_pipeline_store(
        LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: Some("sk-model-key".to_string()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            model_name: Some("gpt-4o-mini".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        billing,
        Arc::new(NoModel),
        Arc::new(PgAiPipelinesStore::with_service(
            pool.clone(),
            Arc::clone(&service),
        )),
    )
    .with_auth_resolver(resolver as Arc<dyn AuthResolver>)
    .with_llm_connector_transport(
        Arc::clone(&api) as Arc<dyn ou_security_connectors::ConnectorTransport>
    );
    if let Some(on) = server_products {
        state = state.with_server_products(ServerProducts::new(Arc::clone(&service), on, false));
    }
    Ok(Some(Route {
        _db: db,
        pool,
        service,
        app: build_app_pipelines_router(Arc::new(state)),
        api,
        project_a,
        project_b,
        owner_a,
        owner_b,
    }))
}

/// A connection saved as the API saves it: its credentials as JSON text, encrypted at rest.
async fn save_connection(
    route: &Route,
    provider: &str,
    secrets: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    save_connection_with(route, provider, json!({}), secrets).await
}

/// The same, with its settings.
async fn save_connection_with(
    route: &Route,
    provider: &str,
    config: Value,
    secrets: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let table = ou_db_pg::metadata::find_table("LlmObservabilityConnection")
        .ok_or("no LlmObservabilityConnection table")?;
    let created = route
        .service
        .create(
            table,
            object(json!({
                "projectId": route.project_a.to_string(),
                "name": format!("{provider} connection"),
                "provider": provider,
                "config": config,
                "secrets": secrets.to_string(),
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the created connection has no id")?;
    Ok(Uuid::parse_str(id)?)
}

async fn post_test(
    route: &Route,
    project: Uuid,
    bearer: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/llm-observability-connection/test")
        .header("authorization", format!("Bearer {bearer}"))
        .header("projectid", project.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = route.app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

fn keys_sent(route: &Route, header_name: &str) -> Vec<String> {
    route
        .api
        .requests()
        .iter()
        .filter_map(|request| request.header_value(header_name).map(str::to_string))
        .collect()
}

#[tokio::test]
async fn the_connect_page_tests_unsaved_settings_and_saved_connections() -> RouteResult {
    let Some(route) = route(None).await? else {
        return Ok(());
    };

    // Settings never saved: the provider is asked with the key typed in.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "provider": "openai", "config": {}, "secrets": { "adminKey": OPENAI_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["provider"], json!("openai"));
    assert_eq!(result["status"], json!("pass"), "{result}");
    assert_eq!(result["counts"]["days"], json!(7));
    assert_eq!(result["counts"]["inputTokens"], json!(1000.0));
    assert_eq!(result["counts"]["requests"], json!(3.0));
    assert_eq!(result["counts"]["costUsd"], json!(0.75));
    assert_eq!(
        route.api.requests().iter().map(path_of).collect::<Vec<_>>(),
        vec![
            "/v1/organization/usage/completions".to_string(),
            "/v1/organization/costs".to_string()
        ]
    );
    assert_eq!(
        keys_sent(&route, "Authorization"),
        vec![
            format!("Bearer {OPENAI_KEY}"),
            format!("Bearer {OPENAI_KEY}")
        ]
    );

    // A saved connection: its credentials are encrypted at rest and read back to test with.
    let saved = save_connection(&route, "anthropic", json!({ "adminKey": STORED_KEY })).await?;
    let at_rest: String = sqlx::query_scalar(
        r#"SELECT "secrets" FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(saved)
    .fetch_one(&route.pool)
    .await?;
    assert!(
        !at_rest.contains(STORED_KEY),
        "stored in plaintext: {at_rest}"
    );
    // A credential the edit form leaves empty keeps the stored one.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "connectionId": saved.to_string(), "config": {}, "secrets": { "adminKey": "" } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["provider"], json!("anthropic"));
    assert_eq!(result["status"], json!("pass"), "{result}");
    assert_eq!(result["counts"]["inputTokens"], json!(400.0));
    assert_eq!(result["counts"]["costUsd"], json!(2.5));
    assert_eq!(
        keys_sent(&route, "x-api-key"),
        vec![STORED_KEY.to_string(), STORED_KEY.to_string()]
    );

    // The edit form's unsaved key is tested over the stored one.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "connectionId": saved.to_string(), "secrets": { "adminKey": NEW_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        keys_sent(&route, "x-api-key").last().map(String::as_str),
        Some(NEW_KEY)
    );

    // A refused key fails the test, says why, and never says the key.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "provider": "openai", "config": {}, "secrets": { "adminKey": REFUSED_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], json!("fail"));
    assert_eq!(result["failureKind"], json!("authentication"));
    assert!(
        result["message"].as_str().is_some_and(|message| {
            message.starts_with("OpenAI completions usage request failed with HTTP 401")
        }),
        "{result}"
    );
    assert!(
        !result.to_string().contains("refused0123456789"),
        "{result}"
    );
    Ok(())
}

/// What is tested is what a save of the form would store: its cloud, left out, is the public one
/// again.
#[tokio::test]
async fn a_saved_connection_is_tested_with_what_its_form_would_store() -> RouteResult {
    let Some(route) = route(None).await? else {
        return Ok(());
    };
    let mut config = object(azure_config());
    config.insert("cloud".to_string(), json!("usgov"));
    let secrets = json!({ "clientSecret": AZURE_SECRET });
    let saved = save_connection_with(&route, "azure-openai", json!(config), secrets).await?;
    config.remove("cloud");
    let form = |secret: &str| {
        json!({
            "connectionId": saved.to_string(),
            "config": config,
            "secrets": { "clientSecret": secret },
        })
    };
    // The stored secret was entered for the other cloud's sign-in: it is asked for.
    let (_, refused) = post_test(&route, route.project_a, &route.owner_a, form("")).await?;
    assert!(
        refused.to_string().contains(
            "Enter the client secret again: a saved client secret is only sent to the address it was entered for."
        ),
        "{refused}"
    );
    assert!(route.api.requests().is_empty());
    let (status, result) =
        post_test(&route, route.project_a, &route.owner_a, form(AZURE_SECRET)).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    let asked = route.api.requests();
    let first = asked.first().ok_or(format!("nobody was asked: {result}"))?;
    assert!(
        first.url.starts_with("https://login.microsoftonline.com/"),
        "{}",
        first.url
    );
    assert_eq!(
        field_of(first, "client_secret").as_deref(),
        Some(AZURE_SECRET)
    );
    Ok(())
}

#[tokio::test]
async fn the_connect_page_tests_a_claude_enterprise_key_by_counting_its_chats() -> RouteResult {
    let Some(route) = route(None).await? else {
        return Ok(());
    };
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "provider": "claude-enterprise", "config": {},
                "secrets": { "complianceAccessKey": CLAUDE_COMPLIANCE_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["provider"], json!("claude-enterprise"));
    assert_eq!(result["status"], json!("pass"), "{result}");
    assert_eq!(
        result["message"],
        json!("Connected. Found conversations in the last 7 days.")
    );
    // What the Connect page shows of a company AI tool: its chats and its people, counted.
    assert_eq!(
        result["counts"],
        json!({ "days": 7, "conversations": 3, "people": 2 })
    );
    // One page of chats, nobody's messages.
    assert_eq!(
        route.api.requests().iter().map(path_of).collect::<Vec<_>>(),
        vec!["/v1/compliance/apps/chats".to_string()]
    );
    assert_eq!(
        keys_sent(&route, "x-api-key"),
        vec![CLAUDE_COMPLIANCE_KEY.to_string()]
    );

    // An admin key cannot read chats: the form is told before anyone is asked.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "provider": "claude-enterprise", "config": {},
                "secrets": { "complianceAccessKey": STORED_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], json!("fail"));
    assert_eq!(result["failureKind"], json!("settings"));
    assert!(
        result["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("This is an Anthropic admin key")),
        "{result}"
    );
    assert_eq!(route.api.requests().len(), 1, "nobody else is asked");
    Ok(())
}

#[tokio::test]
async fn a_saved_connection_is_tested_only_in_its_project_and_by_its_providers_connector(
) -> RouteResult {
    let Some(route) = route(None).await? else {
        return Ok(());
    };
    let anthropic = save_connection(&route, "anthropic", json!({ "adminKey": STORED_KEY })).await?;
    // A row of a provider no catalog lists, as an older release may have left one.
    let unlisted = save_connection(&route, "openai-compatible", json!({ "apiKey": "key" })).await?;

    // Another project's admin cannot test it, and is not told whether it exists.
    let (status, result) = post_test(
        &route,
        route.project_b,
        &route.owner_b,
        json!({ "connectionId": anthropic.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{result}");
    assert_eq!(
        result["message"],
        json!("You are not authorized to access this project's data.")
    );
    let (status, unknown) = post_test(
        &route,
        route.project_b,
        &route.owner_b,
        json!({ "connectionId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(
        (status, &unknown["message"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &result["message"])
    );

    // A provider no catalog lists is not tested: the form is told which providers there are.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "connectionId": unlisted.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], json!("fail"));
    assert_eq!(result["failureKind"], json!("settings"));
    assert_eq!(
        result["message"],
        json!("Provider must be one of the AI providers and AI tools OneUptime can connect to.")
    );
    assert!(route.api.requests().is_empty(), "nobody is asked");
    Ok(())
}

#[tokio::test]
async fn no_connection_is_tested_while_llm_observability_is_switched_off() -> RouteResult {
    let Some(route) = route(Some("incidents")).await? else {
        return Ok(());
    };
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "provider": "openai", "config": {}, "secrets": { "adminKey": OPENAI_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{result}");
    assert!(
        result["message"].as_str().is_some_and(
            |message| message.starts_with("LLM Observability is switched off on this server.")
        ),
        "{result}"
    );
    assert!(route.api.requests().is_empty(), "nobody is asked");
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The reads: an account's usage kept as daily metrics, exactly, and "Read now".
// ---------------------------------------------------------------------------------------------

/// An OpenAI organization whose day of usage a test sets, with the names of its project, its
/// person and its key.
fn openai_account(input_tokens: Arc<Mutex<f64>>) -> Arc<FakeApi> {
    FakeApi::new(move |request, _| {
        let today = Utc::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .map(|at| at.and_utc().timestamp())
            .unwrap_or(0);
        Ok(match path_of(request).as_str() {
            "/v1/organization/usage/completions" => answer(
                200,
                &json!({ "data": [{ "start_time": today, "results": [
                    { "model": "gpt-4o", "project_id": "proj_1", "api_key_id": "key_1",
                      "user_id": "user_1", "input_tokens": *input_tokens.lock(),
                      "output_tokens": 200, "num_model_requests": 3 }
                ]}], "has_more": false }),
            ),
            "/v1/organization/usage/embeddings" => {
                answer(200, &json!({ "data": [], "has_more": false }))
            }
            "/v1/organization/costs" => answer(
                200,
                &json!({ "data": [{ "start_time": today, "results": [
                    { "project_id": "proj_1", "line_item": "gpt-4o, output",
                      "amount": { "value": 0.75, "currency": "usd" } }
                ]}], "has_more": false }),
            ),
            "/v1/organization/projects" => answer(
                200,
                &json!({ "data": [{ "id": "proj_1", "name": "Shop" }], "has_more": false }),
            ),
            "/v1/organization/users" => answer(
                200,
                &json!({ "data": [{ "id": "user_1", "email": "ada@example.com" }], "has_more": false }),
            ),
            "/v1/organization/projects/proj_1/api_keys" => answer(
                200,
                &json!({ "data": [{ "id": "key_1", "name": "ci",
                                    "owner": { "user": { "email": "grace@example.com" } } }],
                         "has_more": false }),
            ),
            other => answer(404, &json!({ "error": format!("no {other}") })),
        })
    })
}

/// What the connection's metric points add up to, by metric and series.
async fn stored_metrics(
    clickhouse: &ou_db_ch::ClickHouseClient,
    connection_id: Uuid,
) -> Result<Vec<(String, String, String, String, f64)>, Box<dyn std::error::Error>> {
    let mut statement = ou_db_ch::Statement::new();
    statement.push_sql(
        "SELECT name, attributes['gen_ai.token.type'] AS tokenType, attributes['user.email'] AS person, attributes['oneuptime.llm.provider.project'] AS project, sum(value) AS total FROM MetricItemV3 WHERE attributes['oneuptime.llm.connection.id'] = ",
    );
    statement.push_param(ou_db_ch::ChParamType::String, connection_id.to_string());
    statement.push_sql(" GROUP BY name, tokenType, person, project ORDER BY name, tokenType");
    let rows = clickhouse
        .query_statement_json_values(&statement, &ou_db_ch::QuerySettings::default())
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
            let total = match &row["total"] {
                Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
                Value::String(text) => text.parse().unwrap_or(f64::NAN),
                _ => f64::NAN,
            };
            (
                text("name"),
                text("tokenType"),
                text("person"),
                text("project"),
                total,
            )
        })
        .collect())
}

async fn connection_row(pool: &PgPool, id: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
    let row: Value = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
                  'lastPulledAt', "lastPulledAt", 'lastSuccessfulPullAt', "lastSuccessfulPullAt",
                  'lastError', "lastError", 'lastPullResult', "lastPullResult",
                  'pullState', "pullState", 'nextPullAt', "nextPullAt", 'serviceId', "serviceId")
             FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

#[tokio::test]
async fn an_openai_account_is_read_into_daily_metrics_and_read_again_exactly() -> RouteResult {
    let Some(route) = route(None).await? else {
        return Ok(());
    };
    let Some((_ch_db, clickhouse)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3"]).await?
    else {
        return Ok(());
    };
    let input = Arc::new(Mutex::new(1000.0));
    let api = openai_account(Arc::clone(&input));
    let connection = save_connection(&route, "openai", json!({ "adminKey": OPENAI_KEY })).await?;
    let stores = ReadStores {
        pool: &route.pool,
        service: route.service.as_ref(),
        clickhouse: Some(&clickhouse),
        valkey: None,
        transport: api.as_ref(),
        chat_importer: None,
        telemetry_ingestion_disabled: false,
    };
    let now = Utc::now();

    let outcome = read_connection(&stores, connection, now).await;
    assert_eq!(outcome.status, ReadStatus::Success, "{outcome:?}");
    let row = connection_row(&route.pool, connection).await?;
    assert_eq!(row["lastError"], Value::Null, "{row}");
    assert!(row["lastSuccessfulPullAt"].is_string(), "{row}");
    let result = &row["lastPullResult"];
    assert_eq!(result["status"], json!("success"), "{row}");
    assert_eq!(result["kind"], json!("usage"));
    // The first read: 30 days, today included.
    assert_eq!(result["days"], json!(30));
    assert_eq!(result["inputTokens"], json!(1000.0));
    assert_eq!(result["outputTokens"], json!(200.0));
    assert_eq!(result["requests"], json!(3.0));
    assert_eq!(result["costUsd"], json!(0.75));
    assert_eq!(result["warnings"], json!([]));
    assert_eq!(result["daysWithUsage"], json!(1));
    let today = Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|at| at.and_utc());
    let today_iso = today.map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    assert_eq!(row["pullState"]["cursor"].as_str(), today_iso.as_deref());
    // Its own telemetry service, named after it.
    let service_id = row["serviceId"].as_str().map(Uuid::parse_str).transpose()?;
    let service_name: Option<String> =
        sqlx::query_scalar(r#"SELECT "name" FROM "Service" WHERE "_id" = $1"#)
            .bind(service_id)
            .fetch_optional(&route.pool)
            .await?;
    assert_eq!(service_name.as_deref(), Some("openai connection"));
    // The window asked for, and the names read.
    let asked = api.requests();
    let first = asked
        .iter()
        .find(|request| path_of(request) == "/v1/organization/usage/completions")
        .ok_or("no usage request")?;
    let window_start = today.map(|at| (at - chrono::Duration::days(29)).timestamp().to_string());
    assert_eq!(query_of(first, "start_time"), window_start);

    let metrics = stored_metrics(&clickhouse, connection).await?;
    let find = |name: &str, token_type: &str| {
        metrics
            .iter()
            .find(|metric| metric.0 == name && metric.1 == token_type)
            .cloned()
    };
    assert_eq!(
        find(LLM_PROVIDER_TOKENS_METRIC_NAME, "input"),
        Some((
            LLM_PROVIDER_TOKENS_METRIC_NAME.to_string(),
            "input".to_string(),
            "ada@example.com".to_string(),
            "Shop".to_string(),
            1000.0
        ))
    );
    assert_eq!(
        find(LLM_PROVIDER_COST_METRIC_NAME, "").map(|metric| metric.4),
        Some(0.75)
    );
    assert_eq!(
        find(LLM_PROVIDER_REQUESTS_METRIC_NAME, "").map(|metric| metric.4),
        Some(3.0)
    );
    let registered: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "MetricType" WHERE "name" LIKE 'oneuptime.llm.provider.%'"#,
    )
    .fetch_one(&route.pool)
    .await?;
    assert_eq!(registered, 3);

    // Read again later: today grew; only the difference is written, and the sum is the figure. It
    // is kept no longer than the installation allows by then.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "maxTelemetryRetentionInDays")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, 7)
           ON CONFLICT ("_id") DO UPDATE SET "maxTelemetryRetentionInDays" = 7"#,
    )
    .execute(&route.pool)
    .await?;
    *input.lock() = 1500.0;
    let outcome = read_connection(&stores, connection, Utc::now()).await;
    assert_eq!(outcome.status, ReadStatus::Success, "{outcome:?}");
    assert_eq!(outcome.result["pointsWritten"], json!(1));
    // A later read reads the last days again, not the month.
    assert_eq!(outcome.result["days"], json!(3));
    let metrics = stored_metrics(&clickhouse, connection).await?;
    let input_total = metrics
        .iter()
        .find(|metric| metric.0 == LLM_PROVIDER_TOKENS_METRIC_NAME && metric.1 == "input")
        .map(|metric| metric.4);
    assert_eq!(input_total, Some(1500.0));
    let days = clickhouse
        .query_statement_json_values(
            &ou_db_ch::Statement::from_sql(
                "SELECT toUInt32(dateDiff('day', createdAt, retentionDate)) AS days, count() > 1 AS isMany
                 FROM MetricItemV3 GROUP BY days ORDER BY days",
            ),
            &ou_db_ch::QuerySettings::default(),
        )
        .await?;
    assert_eq!(
        days,
        [
            json!({ "days": 7, "isMany": 0 }),
            json!({ "days": 15, "isMany": 1 })
        ]
    );
    // Nothing changed: nothing is written.
    let outcome = read_connection(&stores, connection, Utc::now()).await;
    assert_eq!(outcome.result["pointsWritten"], json!(0));
    Ok(())
}

#[tokio::test]
async fn an_azure_subscription_is_read_with_its_tokens_priced() -> RouteResult {
    let Some(route) = route(None).await? else {
        return Ok(());
    };
    let Some((_ch_db, clickhouse)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3"]).await?
    else {
        return Ok(());
    };
    let today = Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|at| at.and_utc())
        .ok_or("no today")?;
    let api = azure_subscription(
        today.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        true,
    );
    // The project prices gpt-4o itself; gpt-4o-mini goes by the list price.
    sqlx::query(
        r#"INSERT INTO "LlmModelPrice" ("_id", "version", "projectId", "modelPrefix",
               "inputPricePerMillionTokensInUSD", "outputPricePerMillionTokensInUSD", "isEnabled")
           VALUES ($1, 1, $2, 'gpt-4o', 2, 10, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(route.project_a)
    .execute(&route.pool)
    .await?;
    let connection = save_connection_with(
        &route,
        "azure-openai",
        azure_config(),
        json!({ "clientSecret": AZURE_SECRET }),
    )
    .await?;
    let stores = ReadStores {
        pool: &route.pool,
        service: route.service.as_ref(),
        clickhouse: Some(&clickhouse),
        valkey: None,
        transport: api.as_ref(),
        chat_importer: None,
        telemetry_ingestion_disabled: false,
    };
    let outcome = read_connection(&stores, connection, Utc::now()).await;
    assert_eq!(outcome.status, ReadStatus::Success, "{outcome:?}");
    let row = connection_row(&route.pool, connection).await?;
    let result = &row["lastPullResult"];
    assert_eq!(result["resources"], json!(2), "{row}");
    assert_eq!(result["inputTokens"], json!(1_002_000.0), "{row}");
    assert_eq!(result["requests"], json!(44.0), "{row}");

    let stored = stored_metrics(&clickhouse, connection).await?;
    let cost: Vec<(String, f64)> = stored
        .iter()
        .filter(|(name, ..)| name == "oneuptime.llm.provider.cost")
        .map(|(_, _, _, project, total)| (project.clone(), *total))
        .collect();
    // eastus-ai's gpt-4o at the project's price: 1M input at 2 and 100k output at 10 = 3.
    // legacy's gpt-4o-mini at the list price.
    let mini = ou_telemetry::pipelines::LlmModelPriceService::compute_cost_usd(
        "gpt-4o-mini",
        2_000,
        500,
        0,
        0,
        &[],
    )
    .ok_or("gpt-4o-mini has no list price")?;
    assert_eq!(cost.len(), 2, "{stored:?}");
    for (project, total) in &cost {
        let expected = if project == "eastus-ai" { 3.0 } else { mini };
        assert!(
            (total - expected).abs() < 1e-9,
            "{project}: {total} vs {expected}"
        );
    }
    let mut estimated = ou_db_ch::Statement::new();
    estimated.push_sql(
        "SELECT DISTINCT attributes['oneuptime.llm.cost.estimated'] AS estimated, attributes['gen_ai.provider.name'] AS provider FROM MetricItemV3 WHERE name = 'oneuptime.llm.provider.cost' AND attributes['oneuptime.llm.connection.id'] = ",
    );
    estimated.push_param(ou_db_ch::ChParamType::String, connection.to_string());
    let rows = clickhouse
        .query_statement_json_values(&estimated, &ou_db_ch::QuerySettings::default())
        .await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["estimated"], json!("true"));
    assert_eq!(rows[0]["provider"], json!("azure.ai.openai"));
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_says_why_and_a_provider_no_catalog_lists_is_read_by_nobody(
) -> RouteResult {
    let Some(route) = route(None).await? else {
        return Ok(());
    };
    let refused = save_connection(&route, "openai", json!({ "adminKey": REFUSED_KEY })).await?;
    let unknown = save_connection(&route, "openai-compatible", json!({ "apiKey": "key" })).await?;
    sqlx::query(
        r#"UPDATE "LlmObservabilityConnection"
              SET "lastPullResult" = '{"readSince": "2026-11-01T00:00:00.000Z", "costUsd": 4}'::jsonb,
                  "pullState" = '{"cursor": "2026-12-01T00:00:00.000Z"}'::jsonb
            WHERE "_id" = $1"#,
    )
    .bind(refused)
    .execute(&route.pool)
    .await?;
    let stores = ReadStores {
        pool: &route.pool,
        service: route.service.as_ref(),
        clickhouse: None,
        valkey: None,
        transport: route.api.as_ref(),
        chat_importer: None,
        telemetry_ingestion_disabled: false,
    };
    let now = Utc::now();

    // The key is refused: a failed read, in the provider's words, the key nowhere; what was
    // covered is kept, the cursor stays, and the next read waits an hour.
    let outcome = read_connection(&stores, refused, now).await;
    assert_eq!(outcome.status, ReadStatus::Failed);
    let row = connection_row(&route.pool, refused).await?;
    assert!(
        row["lastError"].as_str().is_some_and(|error| {
            error.starts_with("OpenAI completions usage request failed with HTTP 401")
        }),
        "{row}"
    );
    assert!(!row.to_string().contains("refused0123456789"), "{row}");
    assert_eq!(
        row["lastPullResult"],
        json!({
            "readSince": "2026-11-01T00:00:00.000Z",
            "status": "failed",
            "failureKind": "authentication",
            "durationMs": row["lastPullResult"]["durationMs"],
            "finishedAt": row["lastPullResult"]["finishedAt"],
        })
    );
    assert_eq!(
        row["pullState"],
        json!({ "cursor": "2026-12-01T00:00:00.000Z" })
    );
    assert_eq!(row["lastSuccessfulPullAt"], Value::Null);
    let next: chrono::DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "nextPullAt" FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(refused)
    .fetch_one(&route.pool)
    .await?;
    assert!(
        (next - (now + chrono::Duration::minutes(60)))
            .num_seconds()
            .abs()
            < 2
    );

    // A provider no catalog lists is asked nothing, and says so.
    let before = route.api.requests().len();
    let outcome = read_connection(&stores, unknown, now).await;
    assert_eq!(outcome.status, ReadStatus::Failed);
    assert_eq!(
        outcome.error.as_deref(),
        Some("Provider must be one of the AI providers and AI tools OneUptime can connect to.")
    );
    assert_eq!(route.api.requests().len(), before);

    // A connection that is turned off is not read.
    sqlx::query(r#"UPDATE "LlmObservabilityConnection" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(refused)
        .execute(&route.pool)
        .await?;
    assert_eq!(
        read_connection(&stores, refused, now).await.status,
        ReadStatus::Skipped
    );

    // A plan without telemetry reads nothing, and is tried again a day later.
    let plan = ReadStores {
        telemetry_ingestion_disabled: true,
        ..stores
    };
    let outcome = read_connection(&plan, unknown, now).await;
    assert_eq!(outcome.status, ReadStatus::Skipped);
    Ok(())
}

async fn post_read_now(
    route: &Route,
    project: Uuid,
    bearer: &str,
    connection: Uuid,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!(
            "/api/llm-observability-connection/{connection}/read-now"
        ))
        .header("authorization", format!("Bearer {bearer}"))
        .header("projectid", project.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))?;
    let response = route.app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

async fn queued_reads(pool: &PgPool) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "payload" FROM "ou_jobs" WHERE "queue" = 'Worker' AND "status" = 'queued'
            ORDER BY "id""#,
    )
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn read_now_and_the_schedule_queue_one_read_per_connection() -> RouteResult {
    let Some(route) = route(None).await? else {
        return Ok(());
    };
    ou_jobs::PgJobQueue::new(route.pool.clone())
        .ensure_schema()
        .await?;
    let enabled = save_connection(&route, "anthropic", json!({ "adminKey": STORED_KEY })).await?;
    let off = save_connection(&route, "openai", json!({ "adminKey": OPENAI_KEY })).await?;
    sqlx::query(r#"UPDATE "LlmObservabilityConnection" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(off)
        .execute(&route.pool)
        .await?;

    // "Read now" queues the connection's read; twice is still one waiting read.
    for _ in 0..2 {
        let (status, body) =
            post_read_now(&route, route.project_a, &route.owner_a, enabled).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({ "queued": true }));
    }
    assert_eq!(
        queued_reads(&route.pool).await?,
        vec![
            json!({ "jobName": LLM_CONNECTION_PULL_JOB, "data": { "connectionId": enabled.to_string() } })
        ]
    );
    let (status, body) = post_read_now(&route, route.project_a, &route.owner_a, off).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        json!("This connection is turned off. Turn it on to read it.")
    );
    let (status, body) = post_read_now(&route, route.project_b, &route.owner_b, enabled).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // The schedule claims what is due once: the enabled connection, whose read waits already,
    // and its next read is moved on; the one turned off is not read.
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&route.pool)
        .await?;
    let now = Utc::now();
    let never = || false;
    assert_eq!(enqueue_due_reads(&route.pool, now, &never).await?, 1);
    assert_eq!(enqueue_due_reads(&route.pool, now, &never).await?, 0);
    assert_eq!(queued_reads(&route.pool).await?.len(), 1);
    let next: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextPullAt" FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(enabled)
    .fetch_one(&route.pool)
    .await?;
    assert!(
        next.is_some_and(|next| (next - (now + chrono::Duration::minutes(15)))
            .num_seconds()
            .abs()
            < 2)
    );
    Ok(())
}
