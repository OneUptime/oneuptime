//! "Test connection" of an AI provider account (`POST /llm-observability-connection/test`,
//! Node's `OpenAIConnector.testConnection` and `AnthropicConnector.testConnection`) against a
//! fake provider API: the requests each makes - key, version, window, grouping, pages - and the
//! answer the dashboard reads (`LlmConnectionTestResult`).

use chrono::{DateTime, Utc};
use ou_ai::llm_connections::test_results::TestStatus;
use ou_ai::llm_connections::{merge_secrets, test_connection, validate_settings, TestedProvider};
use ou_security_connectors::testing::{answer, path_of, query_of, FakeApi};
use serde_json::{json, Map, Value};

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
    assert_eq!(counts.models, 2);
    assert_eq!(counts.people, 2);
    assert_eq!(counts.api_keys, 2);
    assert_eq!(counts.projects, 1);
    assert_eq!(counts.input_tokens, 1010.0);
    assert_eq!(counts.requests, 4.0);
    assert_eq!(counts.cost_usd, 1.5);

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
    assert_eq!(requests[0].header_value("anthropic-version"), Some("2023-06-01"));
    assert_eq!(
        query_of(&requests[0], "starting_at").as_deref(),
        Some("2026-12-12T00:00:00.000Z")
    );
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
        merge_secrets(TestedProvider::OpenAi, &stored, &object(json!({ "adminKey": "" }))),
        Ok(stored.clone())
    );
    assert_eq!(
        merge_secrets(TestedProvider::OpenAi, &stored, &object(json!({ "adminKey": null }))),
        Ok(Map::new())
    );
    assert!(merge_secrets(TestedProvider::OpenAi, &stored, &object(json!({ "typo": null }))).is_err());
}
