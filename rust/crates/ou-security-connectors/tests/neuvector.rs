//! NeuVector: what its connection asks for, and what its test asks the controller, as Node's suite
//! asks it (`NeuVectorConnector.test.ts`), over a fake controller.

use chrono::Utc;
use ou_security_connectors::testing::{answer, json_of, path_of, FakeApi};
use ou_security_connectors::{
    connector, CheckStatus, ConnectorError, ConnectorSettings, FetchOptions, FetchPurpose,
    FetchWindow, HttpRequest, HttpResponse, Provider, TestOptions, TestResult, TransportError,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

type Outcome = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const URL: &str = "https://nv.example.com:10443";
const API_KEY: &str = "oneuptime:secret123";
const USER: &str = "oneuptime";
const PASSWORD: &str = "Zq8w2Rt6yUi4Op0P";
const SESSION: &str = "c3b1a7f0e2d94c58b6a1d0e9f8c7b6a5";
const NOTHING_TO_POLL: &str = "This connection's alerts are sent to OneUptime as they happen, so there is nothing to poll, preview or import.";

fn not_found() -> HttpResponse {
    HttpResponse::new(404, "Not found", BTreeMap::new())
}

/// A NeuVector controller: its summary and its workloads, for an API key or a user's session.
struct Controller {
    workloads: Value,
}

impl Controller {
    fn new() -> Self {
        Self {
            workloads: json!([{
                "id": "a".repeat(64), "name": "pod-1", "display_name": "pod-1",
                "pod_name": "pod-1", "domain": "default", "host_name": "node-1",
                "state": "protect", "cap_quarantine": true
            }]),
        }
    }

    fn serve(self) -> Arc<FakeApi> {
        FakeApi::new(move |request, _| Ok(self.answer(request)))
    }

    fn answer(&self, request: &HttpRequest) -> HttpResponse {
        let path = path_of(request);
        if path == "/v1/auth" {
            return match request.method.as_str() {
                "POST" => {
                    let body = json_of(request);
                    let user = &body["password"];
                    if user["username"] == USER && user["password"] == PASSWORD {
                        answer(
                            200,
                            &json!({ "token": { "token": SESSION, "timeout": 300 } }),
                        )
                    } else {
                        answer(
                            401,
                            &json!({ "code": 1, "error": "Authentication failed", "message": "Authentication failed" }),
                        )
                    }
                }
                "DELETE" => answer(200, &json!({})),
                _ => not_found(),
            };
        }
        let signed_in = request.header_value("X-Auth-Apikey") == Some(API_KEY)
            || request.header_value("X-Auth-Token") == Some(SESSION);
        if !signed_in {
            return answer(401, &json!({ "code": 1, "error": "Authentication failed" }));
        }
        match path.as_str() {
            "/v1/system/summary" => answer(
                200,
                &json!({ "summary": {
                    "hosts": 4, "enforcers": 4, "running_workloads": 50, "running_pods": 20,
                    "platform": "Kubernetes", "kube_version": "1.31.0"
                } }),
            ),
            "/v1/workload" => answer(200, &json!({ "workloads": self.workloads })),
            _ => not_found(),
        }
    }
}

fn settings(config: Value, secrets: Value) -> ConnectorSettings {
    let members = |value: Value| value.as_object().cloned().unwrap_or_default();
    ConnectorSettings {
        provider: Provider::NeuVector,
        config: members(config),
        secrets: members(secrets),
        alerting_only: false,
        blocking: None,
    }
}

fn with_key(url: &str) -> ConnectorSettings {
    settings(
        json!({ "controllerUrl": url }),
        json!({ "apiKey": API_KEY }),
    )
}

async fn test(
    api: &Arc<FakeApi>,
    settings: &ConnectorSettings,
) -> Result<TestResult, ConnectorError> {
    let options = TestOptions {
        request_timeout: Duration::from_secs(5),
        skip_availability: false,
    };
    Ok(connector(Provider::NeuVector, api.clone())?
        .test_connection(settings, &options)
        .await)
}

fn refusal(settings: &ConnectorSettings) -> Result<String, ConnectorError> {
    let connector = connector(Provider::NeuVector, FakeApi::new(|_, _| Ok(not_found())))?;
    Ok(connector
        .validate_settings(settings)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default())
}

#[tokio::test]
async fn a_connection_that_only_receives_alerts_skips_the_controller() -> Outcome {
    let empty = settings(json!({}), json!({}));
    assert_eq!(refusal(&empty)?, "");
    let api = Controller::new().serve();
    let tested = test(&api, &empty).await?;
    assert_eq!(tested.checks.len(), 1);
    assert_eq!(
        tested.checks[0].name,
        "Reach and sign in to the NeuVector controller"
    );
    assert_eq!(tested.checks[0].status, CheckStatus::Skip);
    assert!(tested.checks[0]
        .message
        .contains("No Controller URL is set"));
    assert!(api.requests().is_empty());
    Ok(())
}

#[test]
fn the_controller_needs_its_url_and_one_way_to_sign_in() -> Result<(), ConnectorError> {
    let url_alone = settings(json!({ "controllerUrl": URL }), json!({}));
    assert!(refusal(&url_alone)?.contains("API key"));
    let key_alone = settings(json!({}), json!({ "apiKey": API_KEY }));
    assert!(refusal(&key_alone)?.contains("Controller URL"));
    let both = settings(
        json!({ "controllerUrl": URL, "username": USER }),
        json!({ "apiKey": API_KEY, "password": "pw" }),
    );
    assert!(refusal(&both)?.contains("not both"));
    let nameless_password = settings(json!({ "controllerUrl": URL, "username": USER }), json!({}));
    assert!(refusal(&nameless_password)?.contains("Missing: Password"));
    let bad_key = settings(
        json!({ "controllerUrl": URL }),
        json!({ "apiKey": "no-colon" }),
    );
    assert!(refusal(&bad_key)?.contains("name:secret"));
    let with_user = settings(
        json!({ "controllerUrl": "https://u:p@nv.example.com" }),
        json!({ "apiKey": API_KEY }),
    );
    assert!(refusal(&with_user)?.contains("Keep credentials out of the Controller URL"));
    Ok(())
}

#[tokio::test]
async fn a_test_reads_the_summary_and_the_workloads_with_the_api_key() -> Outcome {
    let api = Controller::new().serve();
    let tested = test(&api, &with_key(URL)).await?;
    assert_eq!(tested.checks.len(), 2);
    assert_eq!(tested.checks[0].status, CheckStatus::Pass);
    assert_eq!(
        tested.checks[0].message,
        "Connected to NeuVector (Kubernetes 1.31.0, 4 hosts, 4 enforcers, 20 running pods)."
    );
    assert_eq!(
        tested.checks[1].name,
        "Read running workloads for quarantine"
    );
    assert_eq!(tested.checks[1].status, CheckStatus::Pass);
    assert!(tested.checks[1]
        .message
        .contains("container quarantine playbooks"));

    let requests = api.requests();
    let asked: Vec<(String, String)> = requests
        .iter()
        .map(|request| (request.method.to_string(), request.url.clone()))
        .collect();
    assert_eq!(
        asked,
        [
            ("GET".to_owned(), format!("{URL}/v1/system/summary")),
            (
                "GET".to_owned(),
                format!("{URL}/v1/workload?brief=true&view=pod&limit=1")
            ),
        ]
    );
    assert!(requests
        .iter()
        .all(|request| request.header_value("X-Auth-Apikey") == Some(API_KEY)));
    Ok(())
}

#[tokio::test]
async fn a_users_session_is_opened_used_and_ended() -> Outcome {
    let mut controller = Controller::new();
    controller.workloads = json!([]);
    let api = controller.serve();
    let user = settings(
        json!({ "controllerUrl": format!("{URL}/v1/"), "username": USER }),
        json!({ "password": PASSWORD }),
    );
    let tested = test(&api, &user).await?;
    assert_eq!(tested.checks[0].status, CheckStatus::Pass);
    assert_eq!(
        tested.checks[1].message,
        "Workload API is readable (no running pods returned yet)."
    );
    let requests = api.requests();
    let paths: Vec<(String, String)> = requests
        .iter()
        .map(|request| (request.method.to_string(), path_of(request)))
        .collect();
    assert_eq!(
        paths,
        [
            ("POST".to_owned(), "/v1/auth".to_owned()),
            ("GET".to_owned(), "/v1/system/summary".to_owned()),
            ("GET".to_owned(), "/v1/workload".to_owned()),
            ("DELETE".to_owned(), "/v1/auth".to_owned()),
        ]
    );
    assert_eq!(
        json_of(&requests[0]),
        json!({ "password": { "username": USER, "password": PASSWORD } })
    );
    for request in &requests[1..] {
        assert_eq!(request.header_value("X-Auth-Token"), Some(SESSION));
    }
    Ok(())
}

#[tokio::test]
async fn a_refused_sign_in_says_what_to_check_and_never_the_password() -> Outcome {
    let api = Controller::new().serve();
    let wrong = settings(
        json!({ "controllerUrl": URL, "username": USER }),
        json!({ "password": "not-the-password" }),
    );
    let tested = test(&api, &wrong).await?;
    assert_eq!(tested.checks[0].status, CheckStatus::Fail);
    assert_eq!(tested.checks[1].status, CheckStatus::Skip);
    let said = &tested.checks[0].message;
    assert!(
        said.starts_with("NeuVector authentication failed (HTTP 401)"),
        "{said}"
    );
    assert!(
        said.ends_with("Check the NeuVector Username and Password."),
        "{said}"
    );
    assert!(!said.contains("not-the-password"), "{said}");

    let expired = settings(
        json!({ "controllerUrl": URL }),
        json!({ "apiKey": "oneuptime:expired" }),
    );
    let tested = test(&api, &expired).await?;
    let said = &tested.checks[0].message;
    assert!(
        said.ends_with(
            "Check that the NeuVector API key (name:secret) is valid and has not expired."
        ),
        "{said}"
    );
    assert!(!said.contains("expired\""), "{said}");
    Ok(())
}

#[tokio::test]
async fn a_controller_reached_over_http_across_a_network_is_a_warning() -> Outcome {
    let api = Controller::new().serve();
    let tested = test(&api, &with_key("http://nv.example.com:10443")).await?;
    assert_eq!(tested.checks[0].status, CheckStatus::Warn);
    assert!(tested.checks[0].message.contains("switch to https"));
    let own = test(&api, &with_key("http://10.0.0.5:10443")).await?;
    assert_eq!(own.checks[0].status, CheckStatus::Pass);
    Ok(())
}

#[tokio::test]
async fn the_organizations_ca_is_what_the_controller_is_checked_against() -> Outcome {
    let ca = "-----BEGIN CERTIFICATE-----\nnot a certificate\n-----END CERTIFICATE-----\n";
    let refused = settings(
        json!({ "controllerUrl": URL }),
        json!({ "apiKey": API_KEY, "caCertificate": ca }),
    );
    assert!(refusal(&refused)?.starts_with("CA certificate is not a certificate in PEM"));
    let over_http = settings(
        json!({ "controllerUrl": "http://nv.example.com" }),
        json!({ "apiKey": API_KEY, "caCertificate": ca }),
    );
    assert!(refusal(&over_http)?.contains("is used only over https"));

    let authority = ou_http_kit::testing::TestCa::new("NeuVector CA")?;
    let trusted = settings(
        json!({ "controllerUrl": URL }),
        json!({ "apiKey": API_KEY, "caCertificate": authority.pem() }),
    );
    let api = Controller::new().serve();
    assert_eq!(
        test(&api, &trusted).await?.checks[0].status,
        CheckStatus::Pass
    );
    for request in api.requests() {
        // Read as every setting is, trimmed.
        assert_eq!(
            request.tls.ca_pems,
            Some(vec![authority.pem().trim().to_owned()])
        );
        assert!(request.tls.cert_pems.is_empty() && request.tls.key_pems.is_empty());
    }

    let untrusted = FakeApi::new(|_, _| {
        Err(TransportError {
            message: "Could not reach data source: Self Signed Certificate.".to_owned(),
            code: Some("DEPTH_ZERO_SELF_SIGNED_CERT"),
        })
    });
    let tested = test(&untrusted, &with_key(URL)).await?;
    assert_eq!(
        tested.checks[0].message,
        "NeuVector system summary failed because the NeuVector controller's TLS certificate is not trusted. Paste your cluster or private CA certificate under CA certificate."
    );
    Ok(())
}

#[tokio::test]
async fn nothing_is_polled_its_alerts_are_sent() -> Outcome {
    let now = Utc::now();
    let options = FetchOptions {
        max_requests: 1,
        max_events: 10,
        request_timeout: Duration::from_secs(5),
        sample_limit: 5,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 5,
    };
    let api = Controller::new().serve();
    let read = connector(Provider::NeuVector, api.clone())?
        .fetch_events(
            &with_key(URL),
            FetchWindow {
                start: now,
                end: now,
            },
            &options,
        )
        .await;
    assert_eq!(
        read.err().map(|error| error.to_string()).as_deref(),
        Some(NOTHING_TO_POLL)
    );
    assert!(api.requests().is_empty());
    Ok(())
}
