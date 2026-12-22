use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_security_connectors::{ConnectorTransport, HttpRequest, HttpResponse, TransportError};
use serde_json::json;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockAnthropicTransport {
    fail_names: bool,
}

#[async_trait]
impl ConnectorTransport for MockAnthropicTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let url = &request.url;
        if url.contains("/organizations/usage_report/messages") {
            let body = json!({
                "data": [{
                    "starting_at": "2026-12-10T00:00:00Z",
                    "results": [
                        {
                            "model": "claude-sonnet-4",
                            "workspace_id": "wrk_1",
                            "api_key_id": "key_1",
                            "account_id": "",
                            "uncached_input_tokens": 1000,
                            "cache_read_input_tokens": 200,
                            "cache_creation": {
                                "ephemeral_5m_input_tokens": 50,
                                "ephemeral_1h_input_tokens": 25
                            },
                            "output_tokens": 300
                        },
                        {
                            "model": "claude-sonnet-4",
                            "workspace_id": "wrk_empty_name",
                            "api_key_id": "key_empty_name",
                            "account_id": "usr_2",
                            "uncached_input_tokens": 500,
                            "output_tokens": 100
                        }
                    ]
                }],
                "has_more": false
            });
            return Ok(HttpResponse::new(200, body.to_string(), BTreeMap::new()));
        }
        if url.contains("/organizations/cost_report") {
            let body = json!({
                "data": [{
                    "starting_at": "2026-12-10T00:00:00Z",
                    "results": [
                        {
                            "workspace_id": "wrk_1",
                            "cost_type": "tokens",
                            "token_type": "uncached_input_tokens",
                            "model": "claude-sonnet-4",
                            "amount": "250",
                            "currency": "USD",
                            "description": "Input tokens"
                        },
                        {
                            "workspace_id": "wrk_1",
                            "cost_type": "tokens",
                            "token_type": "cache_read_input_tokens",
                            "model": "claude-sonnet-4",
                            "amount": "10",
                            "currency": "USD"
                        },
                        {
                            "workspace_id": "wrk_1",
                            "cost_type": "tokens",
                            "token_type": "cache_creation.ephemeral_5m_input_tokens",
                            "model": "claude-sonnet-4",
                            "amount": "5",
                            "currency": "USD"
                        },
                        {
                            "workspace_id": "wrk_1",
                            "cost_type": "tokens",
                            "token_type": "cache_creation.ephemeral_1h_input_tokens",
                            "model": "claude-sonnet-4",
                            "amount": "5",
                            "currency": "USD"
                        },
                        {
                            "workspace_id": "wrk_1",
                            "cost_type": "tokens",
                            "token_type": "unknown_type",
                            "model": "claude-sonnet-4",
                            "amount": "2",
                            "currency": "USD"
                        },
                        {
                            "workspace_id": "wrk_1",
                            "cost_type": "tokens",
                            "amount": "0",
                            "currency": "USD"
                        },
                        {
                            "workspace_id": "wrk_1",
                            "cost_type": "tokens",
                            "amount": "100",
                            "currency": "EUR"
                        }
                    ]
                }],
                "has_more": false
            });
            return Ok(HttpResponse::new(200, body.to_string(), BTreeMap::new()));
        }
        if self.fail_names {
            return Ok(HttpResponse::new(
                403,
                json!({"error": {"message": "forbidden"}}).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/organizations/users") {
            let body = if url.contains("after_id=usr_1") {
                json!({
                    "data": [
                        {"id": "usr_2", "name": "Grace Hopper", "email": ""},
                        {"id": "", "email": "skip@example.com"}
                    ],
                    "has_more": false,
                    "last_id": "usr_2"
                })
            } else {
                json!({
                    "data": [{"id": "usr_1", "email": "ada@example.com"}],
                    "has_more": true,
                    "last_id": "usr_1"
                })
            };
            return Ok(HttpResponse::new(200, body.to_string(), BTreeMap::new()));
        }
        if url.contains("/organizations/api_keys") {
            let body = json!({
                "data": [
                    {
                        "id": "key_1",
                        "name": "Prod CI Key",
                        "principal": {"type": "user_actor", "user_id": "usr_1"}
                    },
                    {
                        "id": "key_empty_name",
                        "name": "",
                        "principal": {"type": "service_actor", "user_id": "ignored"}
                    },
                    {"id": ""}
                ],
                "has_more": false,
                "last_id": "key_empty_name"
            });
            return Ok(HttpResponse::new(200, body.to_string(), BTreeMap::new()));
        }
        if url.contains("/organizations/workspaces") {
            let body = json!({
                "data": [
                    {"id": "wrk_1", "name": "Checkout"},
                    {"id": "wrk_empty_name", "name": ""},
                    {"id": ""}
                ],
                "has_more": false,
                "last_id": "wrk_empty_name"
            });
            return Ok(HttpResponse::new(200, body.to_string(), BTreeMap::new()));
        }
        Ok(HttpResponse::new(
            200,
            json!({}).to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn anthropic_connector_fetches_paginated_usage_costs_names_and_handles_name_failures(
) -> TestResult {
    let now = Utc::now();
    let window = UsageWindow {
        start_day: now - Duration::days(2),
        end_day: now,
    };

    // 1. read_test_window succeeds with default names
    let ok_transport = MockAnthropicTransport { fail_names: false };
    let mut cli = client(&ok_transport, "sk-ant-admin01-test", None, None);
    let test_records = read_test_window(&mut cli, window.start_day, window.end_day).await?;
    assert!(!test_records.is_empty());

    // 2. fetch_usage resolves paginated users, api_keys, and workspaces
    let mut cli2 = client(
        &ok_transport,
        "sk-ant-admin01-test",
        Some(std::time::Duration::from_secs(5)),
        Some("https://anthropic.mock/v1"),
    );
    let fetched = fetch_usage(&mut cli2, window).await?;
    assert!(fetched.warnings.is_empty());
    assert!(fetched.request_count >= 5);
    assert!(fetched.records.iter().any(|r| r.person == "ada@example.com"
        && r.project == "Checkout"
        && r.api_key == "Prod CI Key"));
    assert!(fetched.records.iter().any(|r| r.person == "Grace Hopper"
        && r.project == "wrk_empty_name"
        && r.api_key == "key_empty_name"));

    // 3. fetch_usage falls back to raw IDs + emits warning when name list endpoints return 403
    let fail_names = MockAnthropicTransport { fail_names: true };
    let mut cli3 = client(&fail_names, "sk-ant-admin01-test", None, None);
    let degraded = fetch_usage(&mut cli3, window).await?;
    assert_eq!(degraded.warnings.len(), 1);
    assert!(degraded.warnings[0].contains("Anthropic's ids"));
    assert!(degraded.records.iter().any(|r| r.project == "wrk_1"));

    Ok(())
}
