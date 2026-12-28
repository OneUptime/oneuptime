//! CrowdSec: what its connection asks for, and what its test asks the Local API, as Node's suite
//! asks it (`CrowdSecConnector.test.ts`), over a fake that answers as CrowdSec v1.8.2 does.
//! `crowdsec_tls.rs` asks a Local API of the test's own over TLS.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use ou_security_connectors::testing::{answer, json_of, path_of, query_of, FakeApi};
use ou_security_connectors::transport::is_reached_in_the_clear;
use ou_security_connectors::{
    connector, CheckStatus, ConnectorError, ConnectorSettings, FetchOptions, FetchPurpose,
    FetchWindow, HttpRequest, HttpResponse, Provider, TestOptions, TestResult, TransportError,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

type Outcome = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const MACHINE: &str = "oneuptime";
const PASSWORD: &str = "Rv8n2Qw7xKp4Lm9ZtY3sB6dF";
const URL: &str = "https://lapi.example.com:8080";
const OWN_SCENARIO: &str = "oneuptime/blocklist";
const PASSWORD_HINT: &str = "Check the machine ID and password. `sudo cscli machines list` shows the machine; give it a new password with `sudo cscli machines add <machine ID> --force --auto -f -`.";

/// A token shaped as LAPI's JWT is, its `id` claim the machine.
fn token_of(machine: &str) -> String {
    let claims = URL_SAFE_NO_PAD.encode(json!({ "id": machine, "exp": 1_900_000_000 }).to_string());
    format!("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.{claims}.fake-signature")
}

fn not_found() -> HttpResponse {
    HttpResponse::new(404, "404 page not found", BTreeMap::new())
}

/// CrowdSec's Local API, as far as a connection's test asks it.
struct Lapi {
    /// Its machines, with their passwords.
    machines: Vec<(&'static str, &'static str)>,
    /// Its allowlists; `None` for one older than 1.6.8, which has none.
    allowlists: Option<Value>,
    /// The alerts `/v1/alerts` answers with.
    alerts: Value,
    /// Whether it answers at all.
    is_up: bool,
}

impl Lapi {
    fn new() -> Self {
        Self {
            machines: vec![(MACHINE, PASSWORD)],
            allowlists: Some(json!([])),
            alerts: json!([]),
            is_up: true,
        }
    }

    fn serve(self) -> Arc<FakeApi> {
        FakeApi::new(move |request, _| self.answer(request))
    }

    fn answer(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
        if !self.is_up {
            return Err(TransportError::new(
                "Could not reach data source: Connection Refused.",
            ));
        }
        let bearer = format!("Bearer {}", token_of(MACHINE));
        let signed_in = request.header_value("Authorization") == Some(bearer.as_str());
        Ok(match (request.method.as_str(), path_of(request).as_str()) {
            ("GET", "/health") => answer(200, &json!({ "status": "up" })),
            ("POST", "/v1/watchers/login") => self.login(request),
            (_, "/v1/allowlists" | "/v1/alerts") if !signed_in => answer(
                401,
                &json!({ "code": 401, "message": "cookie token is empty" }),
            ),
            ("GET", "/v1/allowlists") => self
                .allowlists
                .as_ref()
                .map_or_else(not_found, |lists| answer(200, lists)),
            ("GET", "/v1/alerts") => answer(200, &self.alerts),
            _ => not_found(),
        })
    }

    /// The JWT middleware's sign-in: one name and one version for a `User-Agent`, else a refusal
    /// as of a wrong password.
    fn login(&self, request: &HttpRequest) -> HttpResponse {
        let agent = request.header_value("User-Agent").unwrap_or_default();
        let is_agent = agent.split('/').count() == 2 && !agent.contains(' ');
        let body = json_of(request);
        let is_known = self.machines.iter().any(|(machine, password)| {
            body["machine_id"] == *machine && body["password"] == *password
        });
        if !is_agent || !is_known {
            return answer(
                401,
                &json!({ "code": 401, "message": "incorrect Username or Password" }),
            );
        }
        answer(
            200,
            &json!({ "code": 200, "expire": "2026-12-17T12:00:00Z", "token": token_of(MACHINE) }),
        )
    }
}

fn settings(config: Value, secrets: Value) -> ConnectorSettings {
    let members = |value: Value| value.as_object().cloned().unwrap_or_default();
    ConnectorSettings {
        provider: Provider::CrowdSec,
        config: members(config),
        secrets: members(secrets),
        alerting_only: true,
        blocking: None,
    }
}

/// A machine with its password, blocking on or off.
fn machine(blocking: bool) -> ConnectorSettings {
    let mut config = json!({ "lapiUrl": URL, "machineId": MACHINE });
    if blocking {
        config["blockIndicators"] = json!(true);
    }
    settings(config, json!({ "password": PASSWORD }))
}

async fn test(
    api: &Arc<FakeApi>,
    settings: &ConnectorSettings,
) -> Result<TestResult, ConnectorError> {
    let options = TestOptions {
        request_timeout: Duration::from_secs(5),
        skip_availability: false,
    };
    Ok(connector(Provider::CrowdSec, api.clone())
        .test_connection(settings, &options)
        .await)
}

fn statuses(tested: &TestResult) -> Vec<(&str, CheckStatus)> {
    tested
        .checks
        .iter()
        .map(|check| (check.key.as_str(), check.status))
        .collect()
}

fn refusal(settings: &ConnectorSettings) -> Result<String, ConnectorError> {
    let connector = connector(Provider::CrowdSec, FakeApi::new(|_, _| Ok(not_found())));
    Ok(connector
        .validate_settings(settings)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default())
}

/// An alert of OneUptime's blocklist, made by a connection, with one decision on `value`.
fn own_ban(value: &str, duration: &str) -> Value {
    json!({
        "id": 7,
        "scenario": OWN_SCENARIO,
        "meta": [{ "key": "oneuptime_connection", "value": "some-connection" }],
        "decisions": [{
            "id": 70, "origin": "cscli", "scenario": OWN_SCENARIO, "type": "ban",
            "scope": "Ip", "value": value, "duration": duration
        }]
    })
}

#[tokio::test]
async fn nothing_is_asked_of_a_connection_that_only_receives_alerts() -> Outcome {
    let none = settings(json!({}), json!({}));
    assert_eq!(refusal(&none)?, "");
    let api = Lapi::new().serve();
    let tested = test(&api, &none).await?;
    assert_eq!(statuses(&tested), vec![("reachability", CheckStatus::Skip)]);
    assert!(
        tested.checks[0]
            .message
            .contains("only receives CrowdSec's alerts"),
        "{}",
        tested.checks[0].message
    );
    assert!(api.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn blocking_asks_for_the_local_api_and_a_machine() -> Outcome {
    let blocking = settings(json!({ "blockIndicators": true }), json!({}));
    assert_eq!(
        refusal(&blocking)?,
        "To block addresses with CrowdSec, give its Local API URL, and a Machine ID with its Machine password or a Client certificate with its Client key."
    );
    let without = |key: &str| {
        let mut config = json!({ "lapiUrl": URL, "machineId": MACHINE });
        let mut secrets = json!({ "password": PASSWORD });
        for values in [&mut config, &mut secrets] {
            if let Some(values) = values.as_object_mut() {
                values.remove(key);
            }
        }
        settings(config, secrets)
    };
    assert!(refusal(&without("password"))?.ends_with("Missing: Machine password."));
    assert!(refusal(&without("machineId"))?.ends_with("Missing: Machine ID."));
    // The URL first: a machine with nowhere to sign in.
    let nowhere = settings(json!({}), json!({ "password": PASSWORD }));
    assert!(refusal(&nowhere)?.ends_with("Missing: Local API URL."));
    Ok(())
}

#[tokio::test]
async fn the_url_is_one_lapi_answers_at_and_the_machine_id_one_cscli_lists() -> Outcome {
    let with = |url: &str, machine: &str| {
        settings(
            json!({ "lapiUrl": url, "machineId": machine }),
            json!({ "password": PASSWORD }),
        )
    };
    assert!(
        refusal(&with("not a url", MACHINE))?.starts_with("The Local API URL must be an address")
    );
    // A host and port with no scheme reads as a scheme of its own.
    assert_eq!(
        refusal(&with("lapi:8080", MACHINE))?,
        "The Local API URL must use https or http."
    );
    assert!(refusal(&with(URL, "my machine"))?.contains("without spaces or slashes"));
    assert!(refusal(&with("https://u:p@lapi.example.com", MACHINE))?.contains("must not hold"));

    // The API's version is the client's to add.
    let api = Lapi::new().serve();
    test(&api, &with("https://lapi.example.com:8080/v1/", MACHINE)).await?;
    let asked: Vec<String> = api.requests().iter().map(|r| r.url.clone()).collect();
    assert_eq!(asked[0], "https://lapi.example.com:8080/health");
    assert_eq!(asked[1], "https://lapi.example.com:8080/v1/watchers/login");
    Ok(())
}

#[tokio::test]
async fn nothing_is_polled_its_alerts_are_sent() -> Outcome {
    let now = Utc::now();
    let options = FetchOptions {
        max_requests: 1,
        max_events: 1,
        request_timeout: Duration::from_secs(1),
        sample_limit: 1,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 5,
    };
    let api = Lapi::new().serve();
    let read = connector(Provider::CrowdSec, api.clone())
        .fetch_events(
            &machine(false),
            FetchWindow {
                start: now,
                end: now,
            },
            &options,
        )
        .await;
    let said = read
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(said.contains("there is nothing to poll"), "{said}");
    assert!(api.requests().is_empty());
    Ok(())
}

#[test]
fn an_address_is_reached_in_the_clear_over_http_across_a_network() {
    for (url, in_the_clear) in [
        ("https://lapi.example.com:8080", false),
        ("http://127.0.0.1:8080", false),
        ("http://localhost:8080", false),
        ("http://10.0.0.5:8080", false),
        ("http://192.168.1.20:8080", false),
        ("http://[::1]:8080", false),
        ("http://203.0.113.7:8080", true),
        ("http://lapi.example.com:8080", true),
    ] {
        assert_eq!(is_reached_in_the_clear(url), in_the_clear, "{url}");
    }
}

#[tokio::test]
async fn a_test_reaches_signs_in_reads_the_allowlists_and_with_blocking_on_the_bans() -> Outcome {
    let mut lapi = Lapi::new();
    lapi.allowlists = Some(json!([{
        "name": "office",
        "items": [{ "value": "198.51.100.10" }, { "value": "203.0.113.0/24" }, { "value": " " }]
    }]));
    lapi.alerts = json!([
        own_ban("192.0.2.1", "3h57m38s"),
        // Ended: CrowdSec keeps it until it clears it out.
        own_ban("192.0.2.2", "-1m2s"),
        // A person's own ban, of no connection.
        { "id": 8, "scenario": OWN_SCENARIO, "meta": [],
          "decisions": [{ "origin": "cscli", "scenario": OWN_SCENARIO, "value": "192.0.2.3", "duration": "1h" }] }
    ]);
    let api = lapi.serve();

    let off = test(&api, &machine(false)).await?;
    assert_eq!(
        statuses(&off),
        vec![
            ("reachability", CheckStatus::Pass),
            ("authentication", CheckStatus::Pass),
            ("allowlists", CheckStatus::Pass),
        ]
    );
    let names: Vec<&str> = off.checks.iter().map(|check| check.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Reach CrowdSec's Local API",
            "Sign in to the Local API",
            "Read CrowdSec's allowlists"
        ]
    );
    assert_eq!(off.checks[0].message, format!("{URL} answers."));
    assert_eq!(
        off.checks[1].message,
        format!("Signed in as the machine {MACHINE}.")
    );
    assert_eq!(
        off.checks[2].message,
        "CrowdSec has 1 allowlist holding 2 addresses and ranges. OneUptime never bans one of them."
    );

    let on = test(&api, &machine(true)).await?;
    assert_eq!(
        statuses(&on)[3],
        ("block-permission", CheckStatus::Pass),
        "{:?}",
        on.checks
    );
    assert_eq!(on.checks[3].name, "Block with CrowdSec");
    assert!(
        on.checks[3]
            .message
            .contains("It has 1 decision in force on this Local API. Nothing was changed."),
        "{}",
        on.checks[3].message
    );
    assert_eq!(on.checks[3].details, Some(json!({ "bansInForce": 1 })));

    let requests = api.requests();
    // Signed in as the machine, from a User-Agent LAPI takes, and nothing written.
    let login = requests
        .iter()
        .find(|request| path_of(request) == "/v1/watchers/login")
        .ok_or("no sign-in")?;
    assert_eq!(
        json_of(login),
        json!({ "machine_id": MACHINE, "password": PASSWORD })
    );
    let agent = login.header_value("User-Agent").unwrap_or_default();
    assert!(
        agent.starts_with("OneUptime/") && !agent.contains(' '),
        "{agent}"
    );
    let written: Vec<String> = requests
        .iter()
        .filter(|request| request.method != http::Method::GET)
        .map(path_of)
        .filter(|path| path != "/v1/watchers/login")
        .collect();
    assert!(written.is_empty(), "{written:?}");
    let alerts = requests
        .iter()
        .find(|request| path_of(request) == "/v1/alerts")
        .ok_or("no alerts read")?;
    for (name, value) in [
        ("scenario", OWN_SCENARIO),
        ("origin", "cscli"),
        ("has_active_decision", "true"),
        ("limit", "0"),
    ] {
        assert_eq!(query_of(alerts, name).as_deref(), Some(value), "{name}");
    }
    let allowlists = requests
        .iter()
        .find(|request| path_of(request) == "/v1/allowlists")
        .ok_or("no allowlists read")?;
    assert_eq!(
        query_of(allowlists, "with_content").as_deref(),
        Some("true")
    );
    // Over https with no certificates given, the usual checks of the server's certificate.
    assert!(requests
        .iter()
        .all(|request| request.tls == Default::default()));
    Ok(())
}

#[tokio::test]
async fn a_lapi_that_cannot_be_reached_fails_there_saying_where_it_listens() -> Outcome {
    let mut lapi = Lapi::new();
    lapi.is_up = false;
    let tested = test(&lapi.serve(), &machine(true)).await?;
    assert_eq!(
        statuses(&tested),
        vec![
            ("reachability", CheckStatus::Fail),
            ("authentication", CheckStatus::Skip),
            ("block-permission", CheckStatus::Skip),
        ]
    );
    assert_eq!(
        tested.checks[0].message,
        "CrowdSec Local API health check could not be completed: Could not reach data source: Connection Refused."
    );
    let remedy = tested.checks[0].remediation.clone().unwrap_or_default();
    assert!(remedy.contains("api.server.listen_uri"), "{remedy}");
    Ok(())
}

#[tokio::test]
async fn a_machine_lapi_refuses_fails_the_sign_in_with_what_to_do() -> Outcome {
    let api = Lapi::new().serve();
    let wrong = settings(
        json!({ "lapiUrl": URL, "machineId": MACHINE, "blockIndicators": true }),
        json!({ "password": "wrong-password" }),
    );
    let tested = test(&api, &wrong).await?;
    assert_eq!(
        statuses(&tested),
        vec![
            ("reachability", CheckStatus::Pass),
            ("authentication", CheckStatus::Fail),
            ("block-permission", CheckStatus::Skip),
        ]
    );
    let said = &tested.checks[1].message;
    assert!(
        said.starts_with("CrowdSec Local API login failed (HTTP 401)"),
        "{said}"
    );
    assert!(said.ends_with(PASSWORD_HINT), "{said}");
    assert!(!said.contains("wrong-password"), "{said}");
    Ok(())
}

#[tokio::test]
async fn a_lapi_older_than_allowlists_passes_saying_it_has_none() -> Outcome {
    let mut lapi = Lapi::new();
    lapi.allowlists = None;
    let tested = test(&lapi.serve(), &machine(false)).await?;
    assert_eq!(tested.checks[2].status, CheckStatus::Pass);
    assert!(
        tested.checks[2].message.contains("older than 1.6.8"),
        "{}",
        tested.checks[2].message
    );
    Ok(())
}

#[tokio::test]
async fn settings_that_are_wrong_fail_before_anything_is_sent() -> Outcome {
    let api = Lapi::new().serve();
    let nameless = settings(json!({ "lapiUrl": URL }), json!({ "password": PASSWORD }));
    let tested = test(&api, &nameless).await?;
    assert_eq!(statuses(&tested), vec![("reachability", CheckStatus::Fail)]);
    assert!(tested.checks[0].message.ends_with("Missing: Machine ID."));
    assert!(api.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_lapi_reached_over_http_across_a_network_is_a_warning() -> Outcome {
    let api = Lapi::new().serve();
    let plain = settings(
        json!({ "lapiUrl": "http://203.0.113.7:8080", "machineId": MACHINE }),
        json!({ "password": PASSWORD }),
    );
    let tested = test(&api, &plain).await?;
    assert_eq!(tested.checks[0].status, CheckStatus::Warn);
    assert_eq!(
        tested.checks[0].message,
        "http://203.0.113.7:8080 answers over http, so the machine's password crosses the network unencrypted."
    );
    // A network of the operator's own is no warning.
    let own = settings(
        json!({ "lapiUrl": "http://10.0.0.5:8080", "machineId": MACHINE }),
        json!({ "password": PASSWORD }),
    );
    assert_eq!(test(&api, &own).await?.checks[0].status, CheckStatus::Pass);
    Ok(())
}

#[tokio::test]
async fn a_certificate_lapi_does_not_trust_is_named_with_what_to_paste() -> Outcome {
    let api = FakeApi::new(|_, _| {
        Err(TransportError {
            message: "Could not reach data source: Self Signed Certificate.".to_owned(),
            code: Some("DEPTH_ZERO_SELF_SIGNED_CERT"),
        })
    });
    let tested = test(&api, &machine(false)).await?;
    assert_eq!(tested.checks[0].status, CheckStatus::Fail);
    assert_eq!(
        tested.checks[0].message,
        "CrowdSec Local API health check could not be completed. The Local API's certificate is signed by a CA OneUptime does not trust (DEPTH_ZERO_SELF_SIGNED_CERT). Paste your CA's certificate in CA certificate: the one that signed api.server.tls.cert_file of CrowdSec's config.yaml."
    );
    // The certificate says what to change; where LAPI listens is beside the point.
    assert_eq!(tested.checks[0].remediation, None);
    Ok(())
}

#[tokio::test]
async fn lapi_client_finds_and_deletes_non_oneuptime_decisions_and_tolerates_already_gone(
) -> Outcome {
    use ou_security_connectors::crowdsec::{CrowdSecLapiClient, CrowdSecScope};
    use ou_security_connectors::testing::{answer, path_of, query_of, FakeApi};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let deleted_ids = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let deleted_for_handler = Arc::clone(&deleted_ids);
    let alert_calls = Arc::new(AtomicUsize::new(0));
    let alert_calls_for_handler = Arc::clone(&alert_calls);
    let api = FakeApi::new(move |request, _| {
        let path = path_of(request);
        if path == "/v1/watchers/login" {
            return Ok(answer(200, &json!({ "token": "jwt-tok-1" })));
        }
        if path == "/v1/alerts" {
            let call = alert_calls_for_handler.fetch_add(1, Ordering::Relaxed);
            if call == 0 {
                // First authenticated call returns 401 -> client signs in again and retries.
                return Ok(answer(401, &json!({ "message": "expired" })));
            }
            assert_eq!(query_of(request, "ip").as_deref(), Some("203.0.113.10"));
            assert_eq!(
                query_of(request, "has_active_decision").as_deref(),
                Some("true")
            );
            assert_eq!(query_of(request, "limit").as_deref(), Some("0"));
            return Ok(answer(
                200,
                &json!([
                    {
                        "id": 10,
                        "decisions": [
                            // Matches: CrowdSec ban on 203.0.113.10
                            { "id": 101, "type": "ban", "scope": "Ip", "value": "203.0.113.10", "origin": "crowdsec", "scenario": "crowdsecurity/http-probing", "duration": "3h59m" },
                            // Duplicate id across alert -> deduped
                            { "id": 101, "type": "ban", "scope": "Ip", "value": "203.0.113.10", "origin": "crowdsec", "scenario": "crowdsecurity/http-probing", "duration": "3h59m" },
                            // Manual ban -> also lifted
                            { "id": 102, "type": "captcha", "scope": "Ip", "value": "::ffff:203.0.113.10", "origin": "cscli", "scenario": "manual", "duration": "1h" },
                            // OneUptime's own decision -> never lifted here
                            { "id": 103, "type": "ban", "scope": "Ip", "value": "203.0.113.10", "origin": "cscli", "scenario": "oneuptime/blocklist", "duration": "2h" },
                            // Expired decision -> skipped
                            { "id": 104, "type": "ban", "scope": "Ip", "value": "203.0.113.10", "origin": "crowdsec", "scenario": "crowdsecurity/ssh-bf", "duration": "-5m" },
                            // Different scope -> skipped
                            { "id": 105, "type": "ban", "scope": "Range", "value": "203.0.113.0/24", "origin": "crowdsec", "scenario": "crowdsecurity/ssh-bf", "duration": "2h" }
                        ]
                    }
                ]),
            ));
        }
        if let Some(id) = path.strip_prefix("/v1/decisions/") {
            deleted_for_handler.lock().push(id.to_owned());
            if id == "102" {
                return Ok(answer(
                    500,
                    &json!({ "message": "decision with id '102' doesn't exist" }),
                ));
            }
            return Ok(answer(200, &json!({ "nbDeleted": "1" })));
        }
        Ok(answer(404, &json!({ "message": "unexpected" })))
    });

    let client = CrowdSecLapiClient::from_settings(&machine(true), api.clone())?
        .ok_or("expected LAPI client")?;
    let found = client
        .find_decisions_on(CrowdSecScope::Ip, "203.0.113.10")
        .await?;
    let ids: Vec<&str> = found.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec!["101", "102"]);

    for decision in &found {
        client.delete_decision(&decision.id).await?;
    }
    assert_eq!(
        *deleted_ids.lock(),
        vec!["101".to_owned(), "102".to_owned()]
    );

    // Non-numeric ID is rejected before calling LAPI.
    let bad = client.delete_decision("abc").await;
    assert!(bad.is_err());
    Ok(())
}
